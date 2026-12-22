use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use gpui::{
    AppContext as _, Context, Entity, EntityInputHandler as _, Render, TestAppContext, Window, px,
};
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
    TextSelection,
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
