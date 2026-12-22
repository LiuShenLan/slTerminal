use gpui::{
    InteractiveElement as _, IntoElement, ParentElement as _, Render, Styled as _, TestAppContext,
    div,
};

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

/// 模态约束焦点；关闭时沿触发控件、逻辑父链、独立面板默认点和工作区还焦。
#[gpui::test]
fn focus_modal_fallback_after_owner_destroy(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let panel = cx.focus_handle();
        let container = cx.focus_handle();
        let trigger = cx.focus_handle();
        let panel_default = cx.focus_handle();
        let modal = cx.focus_handle();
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
        let container_registration = manager
            .register(&container, panel_token, Some(project(PROJECT_A)), true)
            .unwrap();
        let container_token = container_registration.token();
        let trigger_registration = manager
            .register(&trigger, container_token, Some(project(PROJECT_A)), true)
            .unwrap();
        let trigger_token = trigger_registration.token();
        let default_registration = manager
            .register(
                &panel_default,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let default_token = default_registration.token();
        let modal_registration = manager
            .register(&modal, manager.workspace_token(), None, true)
            .unwrap();
        let modal_token = modal_registration.token();
        manager
            .activate_project(project(PROJECT_A), panel_token, window, cx)
            .unwrap();
        manager.request_focus(trigger_token, window, cx).unwrap();

        manager
            .open_modal(trigger_token, panel_token, modal_token, window, cx)
            .unwrap();
        assert!(modal.is_focused(window));
        assert_eq!(
            manager.request_focus(panel_token, window, cx),
            Err(FocusError::ModalActive)
        );
        assert!(modal.is_focused(window));
        assert_eq!(manager.close_modal(window, cx).unwrap(), trigger_token);
        assert!(trigger.is_focused(window));

        manager
            .open_modal(trigger_token, panel_token, modal_token, window, cx)
            .unwrap();
        drop(trigger);
        drop(trigger_registration);
        assert_eq!(manager.close_modal(window, cx).unwrap(), container_token);
        assert!(container.is_focused(window));
        manager.unregister(trigger_token).unwrap();

        manager
            .open_modal(container_token, panel_token, modal_token, window, cx)
            .unwrap();
        drop(container);
        drop(container_registration);
        manager.unregister(container_token).unwrap();
        assert_eq!(manager.close_modal(window, cx).unwrap(), panel_token);
        assert!(panel.is_focused(window));

        manager
            .open_modal(panel_token, default_token, modal_token, window, cx)
            .unwrap();
        drop(panel);
        drop(panel_registration);
        manager.unregister(panel_token).unwrap();
        assert_eq!(manager.close_modal(window, cx).unwrap(), default_token);
        assert!(panel_default.is_focused(window));

        manager
            .open_modal(default_token, default_token, modal_token, window, cx)
            .unwrap();
        drop(panel_default);
        drop(default_registration);
        manager.unregister(default_token).unwrap();
        assert_eq!(
            manager.close_modal(window, cx).unwrap(),
            manager.workspace_token()
        );
        assert!(workspace.is_focused(window));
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

/// 项目切换只恢复本项目最后焦点；隐藏项目 token 不得抢焦。
#[gpui::test]
fn focus_project_switch_restores_memory(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let a_first = cx.focus_handle();
        let a_second = cx.focus_handle();
        let b_first = cx.focus_handle();
        let b_second = cx.focus_handle();
        let mut manager = FocusManager::new(&workspace);
        let a_first_registration = manager
            .register(
                &a_first,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let a_first_token = a_first_registration.token();
        let a_second_registration = manager
            .register(
                &a_second,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let a_second_token = a_second_registration.token();
        let b_first_registration = manager
            .register(
                &b_first,
                manager.workspace_token(),
                Some(project(PROJECT_B)),
                true,
            )
            .unwrap();
        let b_first_token = b_first_registration.token();
        let b_second_registration = manager
            .register(
                &b_second,
                manager.workspace_token(),
                Some(project(PROJECT_B)),
                true,
            )
            .unwrap();
        let b_second_token = b_second_registration.token();

        assert_eq!(
            manager
                .activate_project(project(PROJECT_A), a_first_token, window, cx)
                .unwrap(),
            a_first_token
        );
        assert!(a_first.is_focused(window));
        manager.request_focus(a_second_token, window, cx).unwrap();
        assert_eq!(
            manager
                .activate_project(project(PROJECT_B), b_first_token, window, cx)
                .unwrap(),
            b_first_token
        );
        assert!(b_first.is_focused(window));
        assert_eq!(
            manager.request_focus(a_second_token, window, cx),
            Err(FocusError::Unavailable)
        );
        assert!(b_first.is_focused(window));
        manager.request_focus(b_second_token, window, cx).unwrap();

        assert_eq!(
            manager
                .activate_project(project(PROJECT_A), a_first_token, window, cx)
                .unwrap(),
            a_second_token
        );
        assert!(a_second.is_focused(window));
        assert_eq!(
            manager
                .activate_project(project(PROJECT_B), b_first_token, window, cx)
                .unwrap(),
            b_second_token
        );
        assert!(b_second.is_focused(window));
    });
}

/// 鼠标等 GPUI 原生入口产生的实际焦点，必须成为切走前的项目记忆。
#[gpui::test]
fn focus_project_switch_snapshots_actual_focus(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let a_default = cx.focus_handle();
        let a_actual = cx.focus_handle();
        let b_default = cx.focus_handle();
        let mut manager = FocusManager::new(&workspace);
        let a_default_registration = manager
            .register(
                &a_default,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let a_default_token = a_default_registration.token();
        let a_actual_registration = manager
            .register(
                &a_actual,
                manager.workspace_token(),
                Some(project(PROJECT_A)),
                true,
            )
            .unwrap();
        let a_actual_token = a_actual_registration.token();
        let b_default_registration = manager
            .register(
                &b_default,
                manager.workspace_token(),
                Some(project(PROJECT_B)),
                true,
            )
            .unwrap();
        let b_default_token = b_default_registration.token();
        manager
            .activate_project(project(PROJECT_A), a_default_token, window, cx)
            .unwrap();
        a_actual.focus(window, cx);
        assert!(a_actual.is_focused(window));

        manager
            .activate_project(project(PROJECT_B), b_default_token, window, cx)
            .unwrap();
        assert_eq!(
            manager
                .activate_project(project(PROJECT_A), a_default_token, window, cx)
                .unwrap(),
            a_actual_token
        );
        assert!(a_actual.is_focused(window));
    });
}

/// 注销逻辑父节点时，幸存子节点接到祖父节点而不是变成不可聚焦孤儿。
#[gpui::test]
fn focus_unregister_reparents_children(cx: &mut TestAppContext) {
    let (_, window) = cx.add_window_view(|_, _| Dummy);
    window.update(|window, cx| {
        let workspace = cx.focus_handle();
        let panel = cx.focus_handle();
        let container = cx.focus_handle();
        let leaf = cx.focus_handle();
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
        let container_registration = manager
            .register(&container, panel_token, Some(project(PROJECT_A)), true)
            .unwrap();
        let container_token = container_registration.token();
        let leaf_registration = manager
            .register(&leaf, container_token, Some(project(PROJECT_A)), true)
            .unwrap();
        let leaf_token = leaf_registration.token();
        manager
            .activate_project(project(PROJECT_A), panel_token, window, cx)
            .unwrap();

        manager.unregister(container_token).unwrap();
        assert_eq!(manager.request_focus(leaf_token, window, cx), Ok(()));
        assert!(leaf.is_focused(window));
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

/// 文本框等子控件不单独注册；普通视图与模态内的真实焦点都不得被误恢复。
#[gpui::test]
fn focus_sync_keeps_focus_inside_rendered_child_controls(cx: &mut TestAppContext) {
    struct NestedControls {
        workspace: FocusHandle,
        panel: FocusHandle,
        panel_child: FocusHandle,
        modal: FocusHandle,
        modal_child: FocusHandle,
    }

    impl Render for NestedControls {
        fn render(&mut self, _: &mut Window, _: &mut gpui::Context<'_, Self>) -> impl IntoElement {
            div()
                .size_full()
                .child(
                    div()
                        .track_focus(&self.panel)
                        .child(div().track_focus(&self.panel_child)),
                )
                .child(
                    div()
                        .track_focus(&self.modal)
                        .child(div().track_focus(&self.modal_child)),
                )
        }
    }

    let (harness, window) = cx.add_window_view(|_, cx| NestedControls {
        workspace: cx.focus_handle(),
        panel: cx.focus_handle().tab_stop(true),
        panel_child: cx.focus_handle().tab_stop(true),
        modal: cx.focus_handle().tab_stop(true),
        modal_child: cx.focus_handle().tab_stop(true),
    });
    window.update(|window, cx| {
        harness.update(cx, |harness, cx| {
            let mut manager = FocusManager::new(&harness.workspace);
            let panel_registration = manager
                .register(
                    &harness.panel,
                    manager.workspace_token(),
                    Some(project(PROJECT_A)),
                    true,
                )
                .unwrap();
            manager
                .activate_project(project(PROJECT_A), panel_registration.token(), window, cx)
                .unwrap();

            harness.panel_child.focus(window, cx);
            manager.sync_window_focus(window, cx);
            assert!(
                harness.panel_child.is_focused(window),
                "普通视图内子控件的真实焦点不得被恢复"
            );

            let modal_registration = manager
                .register(&harness.modal, manager.workspace_token(), None, true)
                .unwrap();
            manager
                .open_modal(
                    panel_registration.token(),
                    panel_registration.token(),
                    modal_registration.token(),
                    window,
                    cx,
                )
                .unwrap();
            harness.modal_child.focus(window, cx);
            manager.sync_window_focus(window, cx);
            assert!(
                harness.modal_child.is_focused(window),
                "模态内子控件的真实焦点不得被恢复"
            );
        });
    });
}
