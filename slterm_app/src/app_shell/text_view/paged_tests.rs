

    fn init_paged_ui(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::app_shell::theme::apply_dark_theme(cx);
        });
    }

    use std::cell::RefCell;
    use std::io;
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use gpui::{AppContext as _, Entity, Render, TestAppContext, Window};
    use slterm_document::{
        DocumentId, DocumentMetadata, DocumentPageCache, DocumentRegistry, PageIndex,
        PagedLineIndex, PagedSource, SourceByteRange, TextStateId,
    };
    use slterm_path::{CanonicalPath, ResolvedPath};
    use uuid::Uuid;

    use super::PagedTextView;
    use crate::app_shell::paged_document::{BoundPageReader, PageReader};

    fn source_for(pages: &[&str]) -> PagedSource {
        let mut offset = 0_u64;
        let mut ranges = Vec::with_capacity(pages.len());
        let mut stats = Vec::with_capacity(pages.len());
        for page in pages {
            let end = offset + page.len() as u64;
            ranges.push(SourceByteRange::new(offset, end).unwrap());
            stats.push((
                page.bytes().filter(|byte| *byte == b'\n').count(),
                page.len(),
                page.ends_with('\n'),
            ));
            offset = end;
        }
        PagedSource::new(
            PageIndex::new(offset, ranges).unwrap(),
            [21; 32],
            PagedLineIndex::from_page_stats(&stats),
        )
    }


    fn make_view(
        cache: Rc<RefCell<DocumentPageCache>>,
        reader: PageReader,
        source: PagedSource,
        cx: &mut gpui::App,
    ) -> Entity<PagedTextView> {
        make_view_with_store(
            cache,
            reader,
            source,
            super::super::view_state::EditorViewStateStore::transient(),
            cx,
        )
    }

    fn make_view_with_store(
        cache: Rc<RefCell<DocumentPageCache>>,
        reader: PageReader,
        source: PagedSource,
        view_states: super::super::view_state::EditorViewStateStore,
        cx: &mut gpui::App,
    ) -> Entity<PagedTextView> {
        let bound_reader = BoundPageReader::new(&source, reader);
        make_view_with_bound_reader(cache, bound_reader, source, view_states, cx)
    }

    fn make_view_with_bound_reader(
        cache: Rc<RefCell<DocumentPageCache>>,
        reader: BoundPageReader,
        source: PagedSource,
        view_states: super::super::view_state::EditorViewStateStore,
        cx: &mut gpui::App,
    ) -> Entity<PagedTextView> {
        let id: DocumentId = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap();
        let mut registry = DocumentRegistry::new();
        registry
            .open(
                id,
                ResolvedPath::new(CanonicalPath::new("D:/work/paged.txt").unwrap(), None),
                source,
                TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                Arc::<[u8]>::default(),
                DocumentMetadata {
                    read_only: true,
                    ..DocumentMetadata::default()
                },
            )
            .unwrap();
        let request = registry.text_request(id, 0).unwrap();
        cx.new(|cx| {
            PagedTextView::new(
                registry.session(id).unwrap(),
                cache,
                reader,
                request,
                slterm_workspace::ViewKey::Editor {
                    project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
                    document_id: id,
                },
                view_states,
                cx,
            )
        })
    }

    struct Host {
        view: Entity<PagedTextView>,
    }

    impl Host {
        fn new(
            cache: Rc<RefCell<DocumentPageCache>>,
            reader: PageReader,
            cx: &mut gpui::Context<'_, Self>,
        ) -> Self {
            Self::with_source(cache, reader, source_for(&["hello\n", "world\n"]), cx)
        }

        fn with_source(
            cache: Rc<RefCell<DocumentPageCache>>,
            reader: PageReader,
            source: PagedSource,
            cx: &mut gpui::Context<'_, Self>,
        ) -> Self {
            let view = make_view(cache, reader, source, cx);
            Self { view }
        }
    }

    impl Render for Host {
        fn render(
            &mut self,
            _: &mut Window,
            _: &mut gpui::Context<'_, Self>,
        ) -> impl gpui::IntoElement {
            self.view.clone()
        }
    }



    /// Paged 没有全文换行索引：显示行记录退回顶部，不把显示行当逻辑行。
    #[gpui::test]
    fn paged_rejects_display_row_scroll_units(cx: &mut TestAppContext) {
        init_paged_ui(cx);
        let id: DocumentId = "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap();
        let key = slterm_workspace::ViewKey::Editor {
            project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
            document_id: id,
        };
        let states = super::super::view_state::EditorViewStateStore::transient();
        states.restore(
            key,
            super::super::view_state::EditorViewState::new(7, 0)
                .with_wrap(true)
                .with_scroll_unit(super::super::view_state::ScrollUnit::DisplayRow),
        );
        let cache = Rc::new(RefCell::new(DocumentPageCache::new()));
        let reader: PageReader = Arc::new(|_| Ok("unused
".to_owned()));
        let view = cx.update(|cx| {
            make_view_with_store(
                cache,
                reader,
                source_for(&["0
1
2
3
4
"]),
                states,
                cx,
            )
        });
        view.update(cx, |view, _| {
            assert_eq!(view.scroll_state_for_test().0, 0);
        });
    }


    #[gpui::test]
    fn paged_view_loads_missing_pages_into_shared_cache(cx: &mut TestAppContext) {
        init_paged_ui(cx);
        let cache = Rc::new(RefCell::new(DocumentPageCache::new()));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = requests.clone();
        let reader: PageReader = Arc::new(move |page| {
            recorded.lock().unwrap().push(page);
            Ok(match page {
                0 => "hello\n".to_owned(),
                1 => "world\n".to_owned(),
                _ => return Err(io::Error::new(io::ErrorKind::InvalidInput, "页号越界")),
            })
        });
        let window = cx.add_window(|_, cx| Host::new(cache.clone(), reader, cx));
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        visual.refresh().unwrap();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        let painted = window
            .update(cx, |host, _, cx| host.view.read(cx).painted_lines.clone())
            .unwrap();
        assert_eq!(painted.borrow().len(), 3);
        visual.run_until_parked();
        assert_eq!(cache.borrow().len(), 2);

        visual.refresh().unwrap();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        assert_eq!(
            painted.borrow().as_slice(),
            &[
                (0, Some("hello".to_owned())),
                (1, Some("world".to_owned())),
                (2, Some(String::new())),
            ]
        );
        let mut requests = requests.lock().unwrap().clone();
        requests.sort_unstable();
        assert_eq!(requests, vec![0, 1]);
        let tasks = window
            .update(cx, |host, _, cx| host.view.read(cx).tasks.len())
            .unwrap();
        assert_eq!(tasks, 0);
    }








    #[gpui::test]
    fn paged_copy_rejects_stale_results_and_read_failures(cx: &mut TestAppContext) {
        init_paged_ui(cx);
        let cache = Rc::new(RefCell::new(DocumentPageCache::new()));
        let reader: PageReader = Arc::new(|_| Ok("ab".to_owned()));
        let view = cx.update(|cx| make_view(cache, reader, source_for(&["ab"]), cx));
        view.update(cx, |view, cx| {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".to_owned()));
            view.copy_generation = 7;
            view.apply_copy_result(6, Ok("old".to_owned()), cx);
            view.apply_copy_result(7, Err(slterm_document::SearchError::ReadFailed), cx);
        });
        cx.update(|cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("sentinel".to_owned())
            );
        });
        view.update(cx, |view, cx| {
            view.apply_copy_result(7, Ok("new".to_owned()), cx);
        });
        cx.update(|cx| {
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some("new".to_owned())
            );
        });
    }











    #[gpui::test]
    fn paged_view_rejects_a_mismatched_source_generation(cx: &mut TestAppContext) {
        init_paged_ui(cx);
        let cache = Rc::new(RefCell::new(DocumentPageCache::new()));
        let reader: PageReader = Arc::new(|_| Ok("unused\n".to_owned()));
        let window = cx.add_window(|_, cx| Host::new(cache.clone(), reader, cx));
        window
            .update(cx, |host, _, cx| {
                host.view.update(cx, |view, cx| {
                    view.pending_pages.insert(0);
                    view.apply_page_result(0, 1, [21; 32], Ok("stale\n".to_owned()), cx);
                    assert!(view.pending_pages.contains(&0));
                });
            })
            .unwrap();
        assert!(cache.borrow().is_empty());
    }







