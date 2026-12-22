use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Bounds, Context, Entity, EntityInputHandler as _, Render, TestAppContext,
    Window, px,
};
use gpui_component::ActiveTheme;
use ropey::Rope;
use slterm_document::{
    DocumentId, DocumentMetadata, DocumentRegistry, EditOrigin, EditTransaction, LanguageId,
    MergePolicy, TextEdit, TextStateId,
};
use slterm_path::{CanonicalPath, ResolvedPath};
use slterm_workspace::ViewKey;
use uuid::Uuid;

include!("editor_tests/wrap.rs");
include!("editor_tests/search.rs");
include!("editor_tests/capabilities.rs");
include!("editor_tests/interaction.rs");
include!("editor_tests/pointer.rs");
include!("editor_tests/invariants.rs");

use super::{
    DocumentEditRequest, DocumentEditResponse, DocumentTextSnapshot, DocumentTextView,
    LayoutMetrics, PaintedQuadKind, TextSelection,
};

fn init_editor_ui(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
    });
}

fn init_editor_actions(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
        crate::app_shell::text_view::init(cx);
    });
}

fn init_editor_wrap(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        crate::app_shell::theme::apply_dark_theme(cx);
        cx.set_global(crate::app_shell::config::Settings::default());
        super::super::init(cx);
    });
}

struct Host {
    registry: Rc<RefCell<DocumentRegistry>>,
    id: DocumentId,
    view: Entity<DocumentTextView>,
    syntax: Option<Rc<RefCell<super::super::syntax::DocumentSyntax>>>,
}

impl Host {
    fn new(text: &str, read_only: bool, cx: &mut Context<'_, Self>) -> Self {
        Self::configured(text, read_only, None, cx)
    }

    fn new_rust(text: &str, cx: &mut Context<'_, Self>) -> Self {
        Self::configured(text, false, Some(LanguageId::Rust), cx)
    }

    fn configured(
        text: &str,
        read_only: bool,
        language: Option<LanguageId>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::configured_with_store(
            text,
            read_only,
            language,
            super::super::view_state::EditorViewStateStore::transient(),
            cx,
        )
    }

    fn configured_with_store(
        text: &str,
        read_only: bool,
        language: Option<LanguageId>,
        view_states: super::super::view_state::EditorViewStateStore,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        cx.set_global(crate::app_shell::config::Settings::default());
        // 编辑器字号是进程级全局值；测试固定默认值，避免用例间顺序依赖。
        super::super::set_editor_font_size_px(super::super::DEFAULT_EDITOR_FONT_SIZE_PX);
        let id: DocumentId = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap();
        let state = TextStateId::from_uuid(Uuid::now_v7()).unwrap();
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                ResolvedPath::new(
                    CanonicalPath::new(if language == Some(LanguageId::Rust) {
                        "D:/work/editor.rs"
                    } else {
                        "D:/work/editor.txt"
                    })
                    .unwrap(),
                    None,
                ),
                Rope::from_str(text),
                state,
                std::sync::Arc::from(text.as_bytes()),
                DocumentMetadata {
                    read_only,
                    ..DocumentMetadata::default()
                },
            )
            .unwrap();
        let registry = Rc::new(RefCell::new(registry));
        let sink_registry = registry.clone();
        let syntax = language.and_then(|language| {
            super::super::syntax::DocumentSyntax::new(
                registry.borrow().session(id).unwrap(),
                language,
            )
            .map(|syntax| Rc::new(RefCell::new(syntax)))
        });
        let view = cx.new(|cx| {
            let session = registry.borrow();
            let mut view = DocumentTextView::new(
                session.session(id).unwrap(),
                Box::new(move |request, _, _| {
                    let mut registry = sink_registry.borrow_mut();
                    let outcome = match request {
                        DocumentEditRequest::Edit(transaction, state) => {
                            registry.apply(transaction, state, Instant::now())?
                        }
                        DocumentEditRequest::Travel { redo } => {
                            if redo {
                                registry.redo(id)
                            } else {
                                registry.undo(id)
                            }?
                        }
                    };
                    Ok(DocumentEditResponse {
                        snapshot: DocumentTextSnapshot::from_session(registry.session(id).unwrap()),
                        outcome,
                    })
                }),
                language.unwrap_or(LanguageId::PlainText),
                syntax.clone(),
                ViewKey::Editor {
                    project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
                    document_id: id,
                },
                view_states,
                cx,
            );
            // 测试夹具按满宽测量软换行；生产编辑域固定预留行标与行号槽位。
            view.git_gutter = false;
            view.line_numbers = false;
            view
        });
        Self {
            registry,
            id,
            view,
            syntax,
        }
    }

    fn text(&self) -> String {
        self.registry
            .borrow()
            .session(self.id)
            .unwrap()
            .text()
            .unwrap()
            .to_string()
    }
}

impl Render for Host {
    fn render(&mut self, _: &mut Window, _: &mut Context<'_, Self>) -> impl gpui::IntoElement {
        self.view.clone()
    }
}

#[gpui::test]
fn extreme_restored_scroll_does_not_overflow_editor_painting_or_hit_testing(
    cx: &mut TestAppContext,
) {
    init_editor_ui(cx);
    let states = super::super::view_state::EditorViewStateStore::transient();
    let key = ViewKey::Editor {
        project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
        document_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap(),
    };
    states.restore(
        key,
        super::super::view_state::EditorViewState::new(0, usize::MAX),
    );
    let window = cx.add_window(|_, cx| Host::configured_with_store("abc", false, None, states, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let view = window.update(cx, |host, _, _| host.view.clone()).unwrap();
    view.update(cx, |view, _| {
        let (line, column, _, _) = view.scroll_state_for_test();
        assert_eq!(line, 0, "恢复行必须夹到真实行范围");
        assert_eq!(column, 3 * 4, "恢复列必须夹到显示列上界，而不是 usize::MAX");
        *view.layout.borrow_mut() = Some(LayoutMetrics {
            bounds: Bounds::default(),
            cell_width: px(8.0),
            line_height: px(20.0),
        });
        let _ = view.byte_for_point(gpui::point(px(0.0), px(0.0)));
    });
}

fn has_keyword(
    painted: &super::PaintedSyntax,
    range: std::ops::Range<usize>,
    color: gpui::Hsla,
) -> bool {
    painted.borrow().iter().any(|(line, runs)| {
        *line == 0
            && runs
                .iter()
                .scan(0, |start, run| {
                    let actual = *start..*start + run.len;
                    *start += run.len;
                    Some((actual, run.color))
                })
                .any(|(actual, actual_color)| actual == range && actual_color == color)
    })
}

#[gpui::test]
fn ime_commits_utf16_edits_through_the_shared_document(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("A😀B", false, cx));
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "中", None, window, cx)
            });
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |host, window, cx| {
            assert_eq!(host.text(), "中A😀B");
            host.view.update(cx, |view, cx| {
                assert_eq!(view.marked_text_range(window, cx), Some(0..1));
                view.replace_text_in_range(None, "🙂", window, cx);
                assert_eq!(view.marked_text_range(window, cx), None);
            });
        })
        .unwrap();
    cx.run_until_parked();
    window
        .update(cx, |host, window, cx| {
            assert_eq!(host.text(), "🙂A😀B");
            host.view.update(cx, |view, cx| {
                let mut adjusted = None;
                assert_eq!(
                    view.text_for_range(0..2, &mut adjusted, window, cx),
                    Some("🙂".to_owned())
                );
                assert_eq!(adjusted, Some(0..2));
            });
        })
        .unwrap();
}

#[gpui::test]
fn painted_view_dispatches_text_input_to_document(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("ab", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual.simulate_input("中");

    window
        .update(cx, |host, _, _| assert_eq!(host.text(), "中ab"))
        .unwrap();
}

/// 编辑后到后台新树到达前，未受影响行必须继续着色。
#[gpui::test]
fn editing_keeps_highlight_until_new_syntax_tree_arrives(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let keyword_color = cx.update(|cx| cx.theme().colors.accent);
    let window = cx.add_window(|_, cx| Host::new_rust("fn main() {}\n", cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    let painted = window
        .update(cx, |host, _, cx| host.view.read(cx).painted_syntax.clone())
        .unwrap();
    for _ in 0..100 {
        std::thread::sleep(Duration::from_millis(1));
        visual.run_until_parked();
        visual.executor().advance_clock(Duration::from_millis(30));
        visual.run_until_parked();
        visual.refresh().unwrap();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        if has_keyword(&painted, 0..2, keyword_color) {
            break;
        }
    }
    assert!(has_keyword(&painted, 0..2, keyword_color));
    painted.borrow_mut().clear();

    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                let end = view.text.len();
                view.selection = TextSelection {
                    anchor: end,
                    head: end,
                };
                view.replace_text_in_range(None, "\n", window, cx);
            });
        })
        .unwrap();
    window
        .update(cx, |host, _, cx| {
            host.view.update(cx, |view, _| {
                *view.layout_cache.borrow_mut() = super::LayoutCache::default();
            });
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        has_keyword(&painted, 0..2, keyword_color),
        "新树到达前未受影响行不得回退为默认前景色: {:?}",
        painted.borrow()
    );
}

#[gpui::test]
fn unchanged_replacement_preserves_selection_and_view_transients(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("ab", false, cx));
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.set_selected_text_range(1..2, window, cx);
                view.replace_text_in_range(None, "b", window, cx);
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    1..2
                );
            });
        })
        .unwrap();
}

#[gpui::test]
fn input_after_a_grapheme_merge_continues_after_the_cluster(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("\u{301}", false, cx));
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.replace_text_in_range(None, "e", window, cx);
                view.replace_text_in_range(None, "x", window, cx);
            });
            assert_eq!(host.text(), "e\u{301}x");
        })
        .unwrap();
}

#[gpui::test]
fn explicit_utf16_ranges_reject_surrogate_internal_offsets(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("😀", false, cx));
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.set_selected_text_range(1..1, window, cx);
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    0..0
                );
                view.replace_text_in_range(Some(1..2), "x", window, cx);
            });
            assert_eq!(host.text(), "😀");
        })
        .unwrap();
}

#[gpui::test]
fn external_edit_rebases_selection_and_marked_range(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("", false, cx));
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "x", None, window, cx);
            });
            let revision = host
                .registry
                .borrow()
                .session(host.id)
                .unwrap()
                .text_revision();
            let transaction = EditTransaction {
                expected_text: None,
                document_id: host.id,
                expected_text_revision: revision,
                edits: vec![TextEdit::new(0..0, "Q")],
                origin: EditOrigin::UserInput,
                merge_policy: MergePolicy::Disallowed,
            };
            host.registry
                .borrow_mut()
                .apply(
                    transaction.clone(),
                    TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                    Instant::now(),
                )
                .unwrap();
            {
                let registry = host.registry.borrow();
                let session = registry.session(host.id).unwrap();
                host.view.update(cx, |view, cx| {
                    view.apply_edit_snapshot(session, &transaction, cx);
                    assert_eq!(view.marked_text_range(window, cx), Some(1..2));
                    assert_eq!(
                        view.selected_text_range(false, window, cx).unwrap().range,
                        2..2
                    );
                });
            }
            host.view.update(cx, |view, cx| {
                view.replace_and_mark_text_in_range(None, "y", None, window, cx);
            });
        })
        .unwrap();
    window
        .update(cx, |host, _, _| assert_eq!(host.text(), "Qy"))
        .unwrap();
}

#[gpui::test]
fn layout_cache_reuses_lines_and_invalidates_text_and_theme(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("abc", false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let first = window
        .update(cx, |host, _, cx| {
            host.view.read(cx).layout_cache.borrow().stats()
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let second = window
        .update(cx, |host, _, cx| {
            host.view.read(cx).layout_cache.borrow().stats()
        })
        .unwrap();
    assert!(second.0 > first.0);
    assert_eq!(second.1, first.1);

    window
        .update(cx, |host, _, cx| {
            host.view.update(cx, |view, _| view.scroll_column = 1)
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let scrolled = window
        .update(cx, |host, _, cx| {
            host.view.read(cx).layout_cache.borrow().stats()
        })
        .unwrap();
    assert!(scrolled.1 > second.1);

    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                view.replace_text_in_range(None, "x", window, cx);
            });
        })
        .unwrap();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let edited = window
        .update(cx, |host, _, cx| {
            host.view.read(cx).layout_cache.borrow().stats()
        })
        .unwrap();
    assert!(edited.1 > scrolled.1);

    visual.update(|_, cx| {
        let theme = gpui_component::Theme::global_mut(cx);
        let accent = theme.accent;
        theme.accent = theme.foreground;
        theme.foreground = accent;
    });
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let themed = window
        .update(cx, |host, _, cx| {
            host.view.read(cx).layout_cache.borrow().stats()
        })
        .unwrap();
    assert!(themed.1 > edited.1);
}

#[gpui::test]
fn keyboard_moves_by_graphemes_and_shift_extends_selection(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| Host::new("A😀e\u{301}\n中", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.simulate_keystrokes("right");
    visual.simulate_keystrokes("right");
    visual.simulate_keystrokes("right");
    visual.simulate_keystrokes("right");
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    6..6
                );
            });
        })
        .unwrap();
    visual.simulate_keystrokes("shift-right");
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                let selection = view.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selection.range, 6..7);
                assert!(!selection.reversed);
            });
        })
        .unwrap();
    visual.simulate_keystrokes("left");
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    6..6
                );
            });
        })
        .unwrap();
}

#[gpui::test]
fn vertical_navigation_preserves_display_column_and_scrolls(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| Host::new("中A\nx\n中😀", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
            host.view.update(cx, |view, cx| {
                view.set_selected_text_range(1..1, window, cx);
            });
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.simulate_keystrokes("down");
    visual.simulate_keystrokes("down");
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    6..6
                );
                let mut metrics = LayoutMetrics {
                    bounds: Bounds::default(),
                    cell_width: px(8.0),
                    line_height: px(20.0),
                };
                metrics.bounds.size.height = px(20.0);
                *view.layout.borrow_mut() = Some(metrics);
                view.scroll_line = 0;
                view.ensure_cursor_visible();
                assert_eq!(view.scroll_line, 2);
            });
        })
        .unwrap();
}

#[gpui::test]
fn keyboard_editing_actions_commit_through_document(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| Host::new("ab", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.simulate_keystrokes("end");
    visual.simulate_keystrokes("backspace");
    visual.simulate_keystrokes("enter");
    visual.simulate_keystrokes("ctrl-a");
    visual.simulate_keystrokes("delete");
    window
        .update(cx, |host, _, _| assert_eq!(host.text(), ""))
        .unwrap();
}

#[gpui::test]
fn undo_redo_travel_the_shared_document_history(cx: &mut TestAppContext) {
    init_editor_actions(cx);
    let window = cx.add_window(|_, cx| Host::new("", false, cx));
    window
        .update(cx, |host, window, cx| {
            let focus = host.view.read(cx).focus.clone();
            window.focus(&focus, cx);
        })
        .unwrap();
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    visual.simulate_input("ab");
    visual.simulate_keystrokes("ctrl-z");
    window
        .update(cx, |host, window, cx| {
            assert_eq!(host.text(), "");
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    0..0
                );
            });
        })
        .unwrap();
    visual.simulate_keystrokes("ctrl-y");
    window
        .update(cx, |host, _, _| assert_eq!(host.text(), "ab"))
        .unwrap();
}

#[gpui::test]
fn mouse_click_drag_and_shift_click_control_selection(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("A中\nB", false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();
    let start = gpui::point(
        metrics.bounds.origin.x + metrics.cell_width * 2.0,
        metrics.bounds.origin.y,
    );
    visual.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::default());
    visual.simulate_mouse_move(
        gpui::point(
            metrics.bounds.origin.x,
            metrics.bounds.origin.y + metrics.line_height,
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    visual.simulate_mouse_up(
        gpui::point(
            metrics.bounds.origin.x,
            metrics.bounds.origin.y + metrics.line_height,
        ),
        gpui::MouseButton::Left,
        gpui::Modifiers::default(),
    );
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    2..3
                );
            });
        })
        .unwrap();
    visual.simulate_mouse_move(
        gpui::point(metrics.bounds.origin.x, metrics.bounds.origin.y),
        None,
        gpui::Modifiers::default(),
    );
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                assert_eq!(
                    view.selected_text_range(false, window, cx).unwrap().range,
                    2..3
                );
            });
        })
        .unwrap();
    visual.simulate_click(
        gpui::point(metrics.bounds.origin.x, metrics.bounds.origin.y),
        gpui::Modifiers {
            shift: true,
            ..gpui::Modifiers::default()
        },
    );
    window
        .update(cx, |host, window, cx| {
            host.view.update(cx, |view, cx| {
                let selection = view.selected_text_range(false, window, cx).unwrap();
                assert_eq!(selection.range, 0..2);
                assert!(selection.reversed);
            });
        })
        .unwrap();
}

#[gpui::test]
fn mouse_wheel_scrolls_lines_and_preserves_fractional_pixels(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("0\n1\n2\n3\n4", false, cx));
    let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let metrics = window
        .update(cx, |host, _, cx| host.view.read(cx).metrics().unwrap())
        .unwrap();
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: metrics.bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(
            px(0.0),
            px(-metrics.line_height.as_f32() / 2.0),
        )),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).scroll_line, 0)
        })
        .unwrap();
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: metrics.bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(
            px(0.0),
            px(-metrics.line_height.as_f32() / 2.0),
        )),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).scroll_line, 1)
        })
        .unwrap();
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: metrics.bounds.center(),
        delta: gpui::ScrollDelta::Lines(gpui::point(0.0, 1.0)),
        modifiers: gpui::Modifiers::default(),
        ..Default::default()
    });
    window
        .update(cx, |host, _, cx| {
            assert_eq!(host.view.read(cx).scroll_line, 0)
        })
        .unwrap();
}

#[gpui::test]
fn read_only_view_rejects_ime_without_touching_document(cx: &mut TestAppContext) {
    init_editor_ui(cx);
    let window = cx.add_window(|_, cx| Host::new("locked", true, cx));
    window
        .update(cx, |host, window, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("paste".to_owned()));
            host.view.update(cx, |view, cx| {
                assert!(!view.accepts_text_input(window, cx));
                view.replace_and_mark_text_in_range(None, "x", None, window, cx);
                view.backspace(cx);
                view.delete(cx);
                view.insert_newline(cx);
                view.paste(cx);
                view.travel_history(false, cx);
            });
            assert_eq!(host.text(), "locked");
        })
        .unwrap();
}
