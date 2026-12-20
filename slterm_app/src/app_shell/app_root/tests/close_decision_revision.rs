//! 关闭决定与正文代次绑定：对话框期间的变化必须重新取得决定。

use super::close::application_markdown_fixture;
use super::*;

/// 决定面打开后正文变化：旧决定不得套用到新内容，必须重新取得决定。
#[gpui::test]
fn close_decision_repeats_when_document_changes_while_open(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
    use crate::i18n::Message;

    let mut fixture = application_markdown_fixture(cx, false);
    assert!(!fixture.window.simulate_close());
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    let before = fixture.root.read_with(cx, |root, _| {
        root.documents
            .session(fixture.document)
            .unwrap()
            .text_revision()
    });
    let _ = crate::notify::drain_in_app_notices();
    fixture.window.update(|window, cx| {
        fixture
            .markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "more ",
                    window,
                    cx,
                );
            });
    });
    let after = fixture.root.read_with(cx, |root, _| {
        root.documents
            .session(fixture.document)
            .unwrap()
            .text_revision()
    });
    assert_ne!(before, after, "测试必须先制造正文代次变化");

    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "正文变化后必须重新打开决定面"
    );
    assert!(!fixture.root.read_with(cx, |root, _| root.close_completed));
    let language = cx.update(|cx| cx.global::<crate::app_shell::config::Settings>().language);
    let notices = crate::notify::drain_in_app_notices();
    assert!(
        notices
            .iter()
            .any(|notice| notice.text == language.text(Message::NotifyCloseDecisionStale)),
        "必须提示重新选择: {notices:?}"
    );

    // 新决定取得后按正常关闭链完成。
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    fixture.window.run_until_parked();
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_none()),
        "重新取得的决定必须收合决定面"
    );
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// 单视图关闭同样绑定正文代次：对话框期间编辑必须重新取得决定。
#[gpui::test]
fn view_close_decision_repeats_when_document_changes_while_open(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;

    let mut fixture = application_markdown_fixture(cx, false);
    let view = ViewKey::Markdown {
        project_id: project_id(PROJECT_A),
        document_id: fixture.document,
    };
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.close_view_from_request(view.clone(), BTreeMap::new(), false, window, cx)
            })
            .unwrap();
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    fixture.window.update(|window, cx| {
        fixture
            .markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "view ",
                    window,
                    cx,
                );
            });
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "正文变化后必须重新取得视图关闭决定"
    );
    assert!(
        fixture.root.read_with(cx, |root, _| {
            root.snapshot
                .registry()
                .project(project_id(PROJECT_A))
                .unwrap()
                .layout()
                .view_keys()
                .contains(&view)
        }),
        "旧决定不得关闭面板"
    );
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// 强制退出决定同样绑定正文代次：对话框期间编辑必须重新取得强制退出决定。
#[gpui::test]
fn force_exit_decision_repeats_instead_of_falling_back_to_normal_close(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;
    use crate::app_shell::app_root::close_failure::{CloseFailureMode, ForceExitPrompt};

    let mut fixture = application_markdown_fixture(cx, false);
    fixture
        .window
        .update(|window, cx| {
            fixture.root.update(cx, |root, cx| {
                root.open_close_failure(CloseFailureMode::Application, window, cx)
            })
        })
        .unwrap();
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.request_force_exit(window, cx));
    });
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some()),
        "脏正文必须先取得强制退出决定"
    );
    fixture.window.update(|window, cx| {
        fixture
            .markdown
            .update(cx, |view, _| view.source_for_test())
            .update(cx, |source, cx| {
                gpui::EntityInputHandler::replace_text_in_range(
                    source,
                    Some(0..0),
                    "force ",
                    window,
                    cx,
                );
            });
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(
            root.close_decision.is_some(),
            "正文变化后必须重新取得强制退出决定"
        );
        assert!(root.force_exit_after_decisions, "不得退化为普通应用关闭");
        assert_eq!(
            root.force_exit_prompt,
            ForceExitPrompt::Normal,
            "重新取得决定前不得开始归档"
        );
    });
    assert!(
        !fixture.paths.local_root().join("recovery-abandon").exists(),
        "失配决定不得触发强制退出归档"
    );
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.cancel_close_decision(window, cx))
            .unwrap();
    });
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}

/// 授权代次推进同样使旧决定失配：必须重新取得决定。
#[gpui::test]
fn close_decision_repeats_when_authorization_generation_changes(cx: &mut TestAppContext) {
    use crate::app_shell::app_root::close_decision::CloseDecisionChoice;

    let mut fixture = application_markdown_fixture(cx, false);
    assert!(!fixture.window.simulate_close());
    assert!(
        fixture
            .root
            .read_with(cx, |root, _| root.close_decision.is_some())
    );
    crate::app_shell::authorization::advance_generation();
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| {
                root.resolve_close_decision(CloseDecisionChoice::Discard, window, cx)
            })
            .unwrap();
    });
    fixture.root.read_with(cx, |root, _| {
        assert!(
            root.close_decision.is_some(),
            "授权代次变化后必须重新打开决定面"
        );
        assert!(root.application_close.is_none());
    });
    fixture.window.update(|window, cx| {
        fixture
            .root
            .update(cx, |root, cx| root.cancel_close_decision(window, cx))
            .unwrap();
    });
    drop(fixture.root);
    cx.update(|_| {});
    fixture
        .runtime
        .shutdown(SingleInstanceCleanup::Succeeded)
        .unwrap();
}
