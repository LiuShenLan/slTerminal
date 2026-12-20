use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{AppContext as _, EntityInputHandler as _, TestAppContext};
use gpui_component::ActiveTheme as _;
use ropey::Rope;
use slterm_document::{DocumentId, DocumentMetadata, DocumentRegistry, TextStateId};
use slterm_path::{CanonicalPath, PathGrant, ResolvedPath};
use slterm_workspace::{ProjectId, ViewKey};
use uuid::Uuid;

use super::{MarkdownRenderServices, MarkdownView, MarkdownViewEvent, ResourceGrantsProvider};
use crate::app_shell::text_view::{
    DocumentEditRequest, DocumentEditResponse, DocumentTextSnapshot, DocumentViewStateBinding,
    EditorViewStateStore, MarkdownViewState,
};

#[gpui::test]
fn markdown_source_render_share_document(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(crate::app_shell::config::Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
        crate::app_shell::markdown::init(cx);
    });
    let id = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            id,
            ResolvedPath::new(CanonicalPath::new("D:/work/README.md").unwrap(), None),
            Rope::from_str("# Old\n"),
            TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
            std::sync::Arc::from(b"# Old\n".as_slice()),
            DocumentMetadata::default(),
        )
        .unwrap();
    let registry = Rc::new(RefCell::new(registry));
    let session = registry.borrow().session(id).unwrap().clone();
    let sink_registry = registry.clone();
    let (view, visual) = cx.add_window_view(|_, cx| {
        MarkdownView::new(
            &session,
            Box::new(move |request, _, _| {
                let mut registry = sink_registry.borrow_mut();
                let outcome = match request {
                    DocumentEditRequest::Edit(transaction, state) => {
                        registry.apply(transaction, state, std::time::Instant::now())?
                    }
                    DocumentEditRequest::Travel { redo } => {
                        if redo {
                            registry.redo(id)?
                        } else {
                            registry.undo(id)?
                        }
                    }
                };
                let session = registry.session(id).unwrap();
                Ok(DocumentEditResponse {
                    snapshot: DocumentTextSnapshot::from_session(session),
                    outcome,
                })
            }),
            None,
            MarkdownRenderServices::default(),
            Rc::new(|_| Vec::new()),
            DocumentViewStateBinding::new(
                ViewKey::Markdown {
                    project_id: ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b")
                        .unwrap(),
                    document_id: id,
                },
                EditorViewStateStore::transient(),
            ),
            cx,
        )
    });
    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.toggle_mode_for_test(window, cx));
        view.read(cx).source_for_test().update(cx, |source, cx| {
            source.replace_text_in_range(Some(0..0), "# New\n\n", window, cx)
        });
    });
    assert_eq!(
        registry
            .borrow()
            .session(id)
            .unwrap()
            .text()
            .unwrap()
            .to_string(),
        "# New\n\n# Old\n"
    );

    let session = registry.borrow().session(id).unwrap().clone();
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.apply_snapshot(&session, cx);
            view.toggle_mode_for_test(window, cx);
        });
    });
    visual.run_until_parked();
    visual.update(|_, cx| {
        let view = view.read(cx);
        assert_eq!(view.rendered_text_for_test(), "New\nOld");
        assert_eq!(view.rendered_revision_for_test(), 1);
    });
}

/// 正文虚拟列表必须占满内容区并真正绘制块；只有大纲可见不算渲染成功。
#[gpui::test]
fn markdown_body_blocks_are_laid_out_and_painted(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "# Heading\n\nparagraph text\n");
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..6 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let block = visual
        .debug_bounds("markdown-block-0")
        .expect("正文首块必须进入绘制");
    assert!(
        block.size.height > gpui::px(0.0),
        "正文块高度必须大于 0: {block:?}"
    );
}

/// 大纲打开时正文必须为浮层预留安全区，关闭后回收完整宽度。
#[gpui::test]
fn markdown_outline_reserves_body_width(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "# Heading\n\nparagraph text\n");
    // 窄窗口让正文可能落入大纲浮层区域，才能验证安全区。
    visual.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(700.0)));
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let block = visual
        .debug_bounds("markdown-block-0")
        .expect("正文首块必须进入绘制");
    let outline = visual
        .debug_bounds("markdown-outline")
        .expect("大纲浮层必须可见");
    assert!(
        block.right() <= outline.left() + gpui::px(1.0),
        "正文不得被大纲遮挡: block={block:?} outline={outline:?}"
    );

    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.toggle_outline_for_test(cx));
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    let expanded = visual
        .debug_bounds("markdown-block-0")
        .expect("关闭大纲后正文仍须绘制");
    assert!(
        expanded.size.width > block.size.width + gpui::px(40.0),
        "关闭大纲后正文必须回收安全区: before={:?} after={:?}",
        block.size,
        expanded.size
    );
}

/// 嵌套标题必须跟随面板 zoom，而不是只跟随界面缩放。
#[gpui::test]
fn markdown_nested_heading_scales_with_panel_zoom(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "> # Nested heading\n");
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let before = visual
        .debug_bounds("markdown-quote-0-0")
        .expect("嵌套标题必须进入绘制")
        .size
        .height;
    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.set_zoom_for_test(2_000, cx));
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let after = visual
        .debug_bounds("markdown-quote-0-0")
        .expect("缩放后嵌套标题仍须绘制")
        .size
        .height;
    let ratio = f32::from(after) / f32::from(before).max(1.0);
    assert!(
        (ratio - 2.0).abs() < 0.2,
        "嵌套标题必须与面板 zoom 同比缩放: before={before:?} after={after:?} ratio={ratio}"
    );
}

/// 上下标必须跟随面板 zoom。
#[gpui::test]
fn markdown_subscript_scales_with_panel_zoom(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "<div><sub>x</sub></div>\n");
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let before = visual
        .debug_bounds("markdown-html-0-text-1-script")
        .expect("上下标文本必须进入绘制")
        .size
        .height;
    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.set_zoom_for_test(2_000, cx));
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    for _ in 0..4 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let after = visual
        .debug_bounds("markdown-html-0-text-1-script")
        .expect("缩放后上下标文本仍须绘制")
        .size
        .height;
    let ratio = f32::from(after) / f32::from(before).max(1.0);
    assert!(
        ratio > 1.8,
        "上下标必须与面板 zoom 同比缩放: before={before:?} after={after:?} ratio={ratio}"
    );
}

/// 脚注标记必须跟随面板 zoom。
#[gpui::test]
fn markdown_footnote_marker_scales_with_panel_zoom(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "text[^1]\n\n[^1]: note\n");
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..6 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let before = visual
        .debug_bounds("markdown-footnote-marker-1")
        .expect("脚注定义标记必须进入绘制")
        .size
        .height;
    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.set_zoom_for_test(2_000, cx));
        window.draw(cx).clear(cx);
    });
    visual.run_until_parked();
    for _ in 0..6 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    let after = visual
        .debug_bounds("markdown-footnote-marker-1")
        .expect("缩放后脚注标记仍须绘制")
        .size
        .height;
    let ratio = f32::from(after) / f32::from(before).max(1.0);
    assert!(
        (ratio - 2.0).abs() < 0.2,
        "脚注标记必须与面板 zoom 同比缩放: before={before:?} after={after:?} ratio={ratio}"
    );
}

/// 等待后台解析完成并经持续绘制把文档投影交给视图。
fn draw_until_document_ready(
    view: &gpui::Entity<MarkdownView>,
    visual: &mut gpui::VisualTestContext,
) {
    visual.run_until_parked();
    visual.refresh().unwrap();
    for _ in 0..20 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        if view.read_with(visual, |view, _| view.document.is_some()) {
            return;
        }
    }
    panic!("文档投影必须就绪");
}

fn resource_view(cx: &mut TestAppContext) -> (gpui::Entity<MarkdownView>, gpui::VisualTestContext) {
    view_for_source(cx, "![pixel](pixel.png)\n")
}

fn view_for_source(
    cx: &mut TestAppContext,
    source: &str,
) -> (gpui::Entity<MarkdownView>, gpui::VisualTestContext) {
    view_for_source_with_services(cx, source, MarkdownRenderServices::default())
}

fn view_for_source_with_services(
    cx: &mut TestAppContext,
    source: &str,
    services: MarkdownRenderServices,
) -> (gpui::Entity<MarkdownView>, gpui::VisualTestContext) {
    view_for_source_with_services_and_grants(cx, source, services, Rc::new(|_| Vec::new()))
}

fn markdown_test_view_key(id: DocumentId) -> ViewKey {
    ViewKey::Markdown {
        project_id: ProjectId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b").unwrap(),
        document_id: id,
    }
}

fn view_for_source_with_services_and_grants(
    cx: &mut TestAppContext,
    source: &str,
    services: MarkdownRenderServices,
    resource_grants: ResourceGrantsProvider,
) -> (gpui::Entity<MarkdownView>, gpui::VisualTestContext) {
    let id = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    view_for_source_with_binding(
        cx,
        source,
        services,
        resource_grants,
        markdown_test_view_key(id),
        EditorViewStateStore::transient(),
    )
}

fn view_for_source_with_binding(
    cx: &mut TestAppContext,
    source: &str,
    services: MarkdownRenderServices,
    resource_grants: ResourceGrantsProvider,
    view_key: ViewKey,
    view_states: EditorViewStateStore,
) -> (gpui::Entity<MarkdownView>, gpui::VisualTestContext) {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(crate::app_shell::config::Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
        crate::app_shell::markdown::init(cx);
    });
    let id = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = DocumentRegistry::new();
    registry
        .open(
            id,
            ResolvedPath::new(CanonicalPath::new("D:/work/README.md").unwrap(), None),
            Rope::from_str(source),
            TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
            std::sync::Arc::from(source.as_bytes()),
            DocumentMetadata::default(),
        )
        .unwrap();
    let session = registry.session(id).unwrap().clone();
    let mut slot = None;
    let window = cx.add_window(|window, cx| {
        let view = cx.new(|cx| {
            MarkdownView::new(
                &session,
                Box::new(|_, _, _| unreachable!("资源回执测试不编辑正文")),
                None,
                services,
                resource_grants,
                DocumentViewStateBinding::new(view_key.clone(), view_states.clone()),
                cx,
            )
        });
        slot = Some(view.clone());
        gpui_component::Root::new(view, window, cx)
    });
    let visual = gpui::VisualTestContext::from_window(window.into(), cx);
    (slot.unwrap(), visual)
}

fn bitmap(red: u8) -> std::sync::Arc<gpui::RenderImage> {
    std::sync::Arc::new(gpui::RenderImage::new([image::Frame::new(
        image::RgbaImage::from_pixel(1, 1, image::Rgba([red, 0, 0, 255])),
    )]))
}

/// 公式失败移除任务句柄并允许有限次自动重试，成功后不再重发。
#[gpui::test]
fn formula_task_retries_after_failure_with_a_bound(cx: &mut TestAppContext) {
    let (view, _) = resource_view(cx);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let key = [9; 32];
            assert!(view.formula_can_schedule(key));
            view.formula_tasks.insert(key, (1, gpui::Task::ready(())));
            assert!(!view.formula_can_schedule(key), "在途任务不得重发");

            let revision = view.revision;
            view.complete_formula(key, 1, revision, Err(()), cx);
            assert!(
                !view.formula_tasks.contains_key(&key),
                "失败必须移除任务句柄"
            );
            assert!(view.formula_can_schedule(key), "失败后必须允许重试");

            view.formula_tasks.insert(key, (2, gpui::Task::ready(())));
            view.complete_formula(key, 2, revision, Err(()), cx);
            assert!(
                !view.formula_can_schedule(key),
                "连续失败达到上限后停止自动重试"
            );

            view.formula_images.insert(key, bitmap(1));
            assert!(!view.formula_can_schedule(key), "已有成功结果不再重发");
        });
    });
}

#[gpui::test]
fn stale_resource_receipts_cannot_overwrite_same_revision_retries(cx: &mut TestAppContext) {
    let (view, _) = resource_view(cx);
    let current_image = bitmap(1);
    let stale_image = bitmap(2);
    cx.update(|cx| {
        view.update(cx, |view, cx| {
            let url = "pixel.png";
            let revision = view.revision;
            view.image_tasks
                .insert(url.to_owned(), (2, gpui::Task::ready(())));
            view.complete_image(url, 2, revision, Ok(current_image.clone()), cx);
            view.complete_image(url, 1, revision, Ok(stale_image.clone()), cx);
            assert!(std::sync::Arc::ptr_eq(
                view.images.get(url).unwrap(),
                &current_image
            ));

            let key = [7; 32];
            view.formula_tasks.insert(key, (4, gpui::Task::ready(())));
            view.complete_formula(key, 4, revision, Ok(current_image.clone()), cx);
            view.complete_formula(key, 3, revision, Ok(stale_image), cx);
            assert!(std::sync::Arc::ptr_eq(
                view.formula_images.get(&key).unwrap(),
                &current_image
            ));
        });
    });
}

#[gpui::test]
fn remote_image_render_never_fetches_and_click_fetches_once(cx: &mut TestAppContext) {
    use crate::app_shell::markdown::MarkdownResourceError;
    use crate::app_shell::markdown::local_resource::MarkdownImageService;
    use crate::app_shell::markdown::remote_resource::{RemoteImageFetch, RemoteImageResponse};

    struct CountingRemote(Arc<AtomicUsize>);
    impl RemoteImageFetch for CountingRemote {
        fn fetch(&self, _url: &str) -> Result<RemoteImageResponse, MarkdownResourceError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Err(MarkdownResourceError::Read)
        }
    }

    let calls = Arc::new(AtomicUsize::new(0));
    let images =
        MarkdownImageService::default().with_remote_fetch(Arc::new(CountingRemote(calls.clone())));
    let services = MarkdownRenderServices {
        images: Arc::new(std::sync::Mutex::new(images)),
        formulas: None,
    };
    let (view, mut visual) = view_for_source_with_services(
        cx,
        "![remote](https://images.example/a.png)
",
        services,
    );
    visual.run_until_parked();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "渲染可见远程图片不得触发网络请求"
    );

    let owner = view.downgrade();
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.load_image_on_click("https://images.example/a.png", &owner, cx);
        });
    });
    visual.run_until_parked();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "显式点击必须只发起一次请求"
    );
}

#[gpui::test]
fn repeated_image_click_does_not_restart_requests(cx: &mut TestAppContext) {
    let (view, mut visual) = resource_view(cx);
    let owner = view.downgrade();
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            let url = "https://images.example/a.png";
            view.load_image_on_click(url, &owner, cx);
            let first = view.remote_image_generations[url];
            assert!(view.image_tasks.contains_key(url));
            view.load_image_on_click(url, &owner, cx);
            assert_eq!(
                view.remote_image_generations[url], first,
                "已发起或已加载的图片重复点击不得重启请求"
            );
        });
    });
}

#[gpui::test]
fn markdown_viewport_releases_offscreen_resource_bitmaps(cx: &mut TestAppContext) {
    let (view, mut visual) = resource_view(cx);
    visual.run_until_parked();
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.images.insert("current.png".to_owned(), bitmap(1));
            view.images.insert("offscreen.png".to_owned(), bitmap(2));
            view.image_blocks
                .insert("current.png".to_owned(), BTreeSet::from([0]));
            view.image_blocks
                .insert("offscreen.png".to_owned(), BTreeSet::from([20]));
            view.image_failures.insert("offscreen.png".to_owned());
            view.image_tasks
                .insert("offscreen.png".to_owned(), (8, gpui::Task::ready(())));
            view.formula_images.insert([1; 32], bitmap(3));
            view.formula_images.insert([2; 32], bitmap(4));
            view.formula_blocks.insert([1; 32], BTreeSet::from([0]));
            view.formula_blocks.insert([2; 32], BTreeSet::from([20]));

            view.schedule_blocks(0..4, cx);

            assert!(view.images.contains_key("current.png"));
            assert!(!view.images.contains_key("offscreen.png"));
            assert!(!view.image_blocks.contains_key("offscreen.png"));
            assert!(!view.image_failures.contains("offscreen.png"));
            assert!(!view.image_tasks.contains_key("offscreen.png"));
            assert!(view.formula_images.contains_key(&[1; 32]));
            assert!(!view.formula_images.contains_key(&[2; 32]));
            assert!(!view.formula_blocks.contains_key(&[2; 32]));
        });
    });
}

#[gpui::test]
fn markdown_source_mode_releases_render_resource_bitmaps(cx: &mut TestAppContext) {
    let (view, mut visual) = resource_view(cx);
    visual.run_until_parked();
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.images.insert("pixel.png".to_owned(), bitmap(1));
            view.image_blocks
                .insert("pixel.png".to_owned(), BTreeSet::from([0]));
            view.formula_images.insert([1; 32], bitmap(2));
            view.formula_blocks.insert([1; 32], BTreeSet::from([0]));

            view.toggle_mode_for_test(window, cx);

            assert!(view.images.is_empty());
            assert!(view.formula_images.is_empty());
            assert!(view.image_blocks.is_empty());
            assert!(view.formula_blocks.is_empty());
        });
    });
}

#[gpui::test]
fn markdown_source_rejects_independent_language_override(cx: &mut TestAppContext) {
    let (view, mut visual) = resource_view(cx);
    visual.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.toggle_mode_for_test(window, cx);
            view.source_for_test().update(cx, |source, cx| {
                source.apply_language_override(Some(slterm_document::LanguageId::Rust), None, cx);
                assert_eq!(source.language_override(), None);
            });
        });
    });
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let source = visual.update(|_, cx| view.read(cx).source_for_test());
    let selector =
        Box::leak(format!("document-language-selector-{}", source.entity_id()).into_boxed_str());
    assert!(visual.debug_bounds(selector).is_none());
}

#[gpui::test]
fn markdown_ctrl_wheel_zooms_and_toolbar_label_resets(cx: &mut TestAppContext) {
    let (view, mut visual) = resource_view(cx);
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let bounds = visual.debug_bounds("markdown-view").unwrap();
    let modifiers = gpui::Modifiers {
        control: true,
        ..gpui::Modifiers::default()
    };
    visual.simulate_event(gpui::ScrollWheelEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(24.0))),
        modifiers,
        ..Default::default()
    });
    assert_eq!(view.read_with(&visual, |view, _| view.zoom), 1_100);

    visual.update(|window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    visual.simulate_keystrokes("ctrl-0");
    assert_eq!(
        view.read_with(&visual, |view, _| view.zoom),
        1_100,
        "Ctrl+0 不得再绑定面板 zoom"
    );
    let reset = visual
        .debug_bounds("markdown-zoom-reset")
        .expect("百分比标签必须可点击");
    visual.simulate_click(reset.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        view.read_with(&visual, |view, _| view.zoom),
        1_000,
        "点击百分比标签必须重置 zoom"
    );

    visual.simulate_event(gpui::ScrollWheelEvent {
        position: bounds.center(),
        delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-24.0))),
        modifiers,
        ..Default::default()
    });
    assert_eq!(view.read_with(&visual, |view, _| view.zoom), 909);
}

#[gpui::test]
fn markdown_rendered_search_navigates_visible_matches(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "alpha\n\nbeta alpha\n");
    visual.run_until_parked();
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).focus_handle(cx).focus(window, cx);
    });

    visual.simulate_keystrokes("ctrl-f");
    assert!(visual.debug_bounds("markdown-search-input").is_some());
    visual.simulate_input("alpha");
    visual.run_until_parked();
    let search = view.read_with(&visual, |view, cx| {
        let search = view.search.as_ref().unwrap();
        (
            search.input.read(cx).value().to_string(),
            search.matches.len(),
        )
    });
    assert_eq!(search, ("alpha".to_owned(), 2));
    assert_eq!(
        view.read_with(&visual, |view, _| view.reading_top_for_test()),
        (0, 0)
    );

    visual.simulate_keystrokes("enter");
    assert_eq!(
        view.read_with(&visual, |view, _| view
            .search
            .as_ref()
            .and_then(|search| search.active)),
        Some(1),
        "Enter 必须前进到下一个可见匹配"
    );
    visual.simulate_keystrokes("shift-enter");
    assert_eq!(
        view.read_with(&visual, |view, _| view
            .search
            .as_ref()
            .and_then(|search| search.active)),
        Some(0),
        "Shift+Enter 必须回到上一个可见匹配"
    );
    visual.simulate_keystrokes("escape");

    assert!(visual.debug_bounds("markdown-search-input").is_none());
    visual.update(|window, cx| {
        assert_eq!(window.focused(cx), Some(view.read(cx).focus_handle(cx)));
    });
}

#[gpui::test]
fn markdown_revision_change_releases_view_resource_bitmaps(cx: &mut TestAppContext) {
    let (view, _) = resource_view(cx);
    cx.update(|cx| {
        view.update(cx, |view, _| {
            view.images.insert("old.png".to_owned(), bitmap(1));
            view.formula_images.insert([3; 32], bitmap(2));
            let snapshot = DocumentTextSnapshot {
                text: Rope::from_str("new\n"),
                revision: view.revision + 1,
                text_state: TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                read_only: false,
                manual_read_only: false,
                inherently_read_only: false,
                encoding: slterm_document::TextEncoding::default(),
            };
            view.adopt_snapshot(snapshot, view.location.clone());
            assert!(view.images.is_empty());
            assert!(view.formula_images.is_empty());
        });
    });
}

/// 大纲必须是按标题层级缩进的浮层，且不改变正文可用宽度。
#[gpui::test]
fn markdown_outline_is_hierarchical_overlay_without_shrinking_content(cx: &mut TestAppContext) {
    let (view, mut visual) =
        view_for_source(cx, "# Top\n\n## Child\n\n### Grand\n\n## Sibling\n\ntext\n");
    visual.run_until_parked();
    visual.refresh().unwrap();
    // 解析在后台完成；持续绘制直到文档投影就绪。
    for _ in 0..20 {
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        if view.read_with(&visual, |view, _| view.document.is_some()) {
            break;
        }
    }
    assert!(
        view.read_with(&visual, |view, _| view.document.is_some()),
        "文档投影必须就绪"
    );

    let content_with_outline = visual
        .debug_bounds("markdown-content")
        .expect("正文区域必须可定位");
    let outline = visual
        .debug_bounds("markdown-outline")
        .expect("大纲必须渲染为浮层");
    assert_eq!(
        outline.origin.x + outline.size.width,
        content_with_outline.origin.x + content_with_outline.size.width,
        "大纲浮层应贴靠正文右侧"
    );

    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.toggle_outline_for_test(cx));
        window.draw(cx).clear(cx);
    });
    let content_without_outline = visual
        .debug_bounds("markdown-content")
        .expect("关闭大纲后正文仍须可定位");
    assert!(
        (f32::from(content_without_outline.size.width)
            - f32::from(content_with_outline.size.width))
        .abs()
            <= 1.0,
        "大纲浮层不得挤占正文宽度"
    );

    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.toggle_outline_for_test(cx));
        window.draw(cx).clear(cx);
    });
    let top = visual
        .debug_bounds("markdown-heading-0")
        .expect("一级标题必须可定位");
    let child = visual
        .debug_bounds("markdown-heading-1")
        .expect("二级标题必须可定位");
    let grand = visual
        .debug_bounds("markdown-heading-2")
        .expect("三级标题必须可定位");
    let sibling = visual
        .debug_bounds("markdown-heading-3")
        .expect("同级标题必须可定位");
    assert!(
        child.origin.x > top.origin.x,
        "二级标题必须比一级标题缩进更深"
    );
    assert!(
        grand.origin.x > child.origin.x,
        "三级标题必须比二级标题缩进更深"
    );
    assert_eq!(sibling.origin.x, child.origin.x, "同级标题必须保持同一缩进");
}

/// 渲染态必须能用键盘切换大纲、滚动和激活链接。
#[gpui::test]
fn markdown_render_mode_is_keyboard_operable(cx: &mut TestAppContext) {
    let source = format!(
        "# Top

[first](https://example.com/a)

## Child

[second](https://example.com/b)

{}",
        (0..80)
            .map(|index| format!(
                "paragraph {index}

"
            ))
            .collect::<String>()
    );
    let (view, mut visual) = view_for_source(cx, &source);
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    });

    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(visual.debug_bounds("markdown-outline").is_some());
    visual.simulate_keystrokes("ctrl-shift-o");
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        visual.debug_bounds("markdown-outline").is_none(),
        "Ctrl+Shift+O 必须切换大纲"
    );
    visual.simulate_keystrokes("ctrl-shift-o");
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(visual.debug_bounds("markdown-outline").is_some());

    let start = view.read_with(&visual, |view, _| view.reading_top_for_test());
    visual.simulate_keystrokes("down");
    let after_line = view.read_with(&visual, |view, _| view.reading_top_for_test());
    assert!(after_line > start, "方向键必须滚动渲染正文");
    visual.simulate_keystrokes("pagedown");
    let after_page = view.read_with(&visual, |view, _| view.reading_top_for_test());
    assert!(after_page > after_line, "PageDown 必须按页滚动");
    visual.simulate_keystrokes("end");
    let after_end = view.read_with(&visual, |view, _| view.reading_top_for_test());
    assert!(after_end > after_page, "End 必须滚动到底部");
    visual.simulate_keystrokes("home");
    assert_eq!(
        view.read_with(&visual, |view, _| view.reading_top_for_test()),
        (0, 0),
        "Home 必须回到顶部"
    );

    let opened = Rc::new(RefCell::new(Vec::new()));
    let sink = opened.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MarkdownViewEvent, _| {
            if let MarkdownViewEvent::OpenLink(link) = event {
                sink.borrow_mut().push(link.url().to_owned());
            }
        })
    });
    visual.simulate_keystrokes("alt-down");
    visual.simulate_keystrokes("alt-enter");
    assert_eq!(
        opened.borrow().as_slice(),
        ["https://example.com/a".to_owned()],
        "Alt+↓/Alt+Enter 必须聚焦并激活首个链接"
    );
    visual.simulate_keystrokes("alt-down");
    visual.simulate_keystrokes("alt-enter");
    assert_eq!(
        opened.borrow().as_slice(),
        [
            "https://example.com/a".to_owned(),
            "https://example.com/b".to_owned()
        ],
        "再次 Alt+↓ 必须前进到下一个链接"
    );
    visual.simulate_keystrokes("alt-up");
    visual.simulate_keystrokes("alt-enter");
    assert_eq!(
        opened.borrow().last().map(String::as_str),
        Some("https://example.com/a"),
        "Alt+↑ 必须回到上一个链接"
    );
}

/// 程序化跳转与阅读位置恢复必须把目标块带入渲染调度。
#[gpui::test]
fn markdown_programmatic_jump_and_restore_schedule_target_blocks(cx: &mut TestAppContext) {
    let source = format!(
        "{}[tail](https://example.com/tail)\n\n{}",
        (0..40)
            .map(|index| format!("paragraph {index}\n\n"))
            .collect::<String>(),
        (0..200)
            .map(|index| format!("after {index}\n\n"))
            .collect::<String>()
    );
    let (view, mut visual) = view_for_source(cx, &source);
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    visual.simulate_keystrokes("alt-down");
    let mut jumped = false;
    for _ in 0..20 {
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        jumped = view.read_with(&visual, |view, _| {
            let Some(document) = view.document.as_ref() else {
                return false;
            };
            let Some(link) = document.links().first() else {
                return false;
            };
            view.renderer.outcome(link.block()).is_some()
        });
        if jumped {
            break;
        }
    }
    assert!(jumped, "链接跳转必须调度目标块渲染");

    // 恢复阅读位置到尚未渲染的块，重新解析后同样必须调度该块。
    view.update(cx, |view, _| view.set_reading_for_test(40, 0));
    visual.update(|window, cx| {
        view.update(cx, |view, cx| view.toggle_mode_for_test(window, cx));
        view.update(cx, |view, cx| view.toggle_mode_for_test(window, cx));
    });
    let mut restored = false;
    for _ in 0..20 {
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        restored = view.read_with(&visual, |view, _| {
            let Some(document) = view.document.as_ref() else {
                return false;
            };
            document
                .blocks()
                .get(40)
                .is_some_and(|block| view.renderer.outcome(block.id()).is_some())
        });
        if restored {
            break;
        }
    }
    assert!(restored, "阅读位置恢复必须调度目标块渲染");
    assert_eq!(
        view.read_with(&visual, |view, _| view.reading_top_for_test()),
        (40, 0),
        "恢复位置必须停在持久化的块"
    );
}

/// 共享编辑连续到达时只合并为一次可见态解析，不按每次按键重建全文。
#[gpui::test]
fn shared_edit_burst_coalesces_into_one_markdown_parse(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "# Title\n\nbody\n");
    draw_until_document_ready(&view, &mut visual);
    visual.run_until_parked();
    let before = view.read_with(&visual, |view, _| view.parse_start_count_for_test());

    for _ in 0..8 {
        view.update(&mut visual, |view, cx| {
            view.schedule_shared_edit_parse_for_test(cx);
        });
    }
    assert_eq!(
        view.read_with(&visual, |view, _| view.parse_start_count_for_test()),
        before,
        "合并窗口内不得启动解析"
    );

    visual
        .executor()
        .advance_clock(std::time::Duration::from_millis(
            super::MARKDOWN_PARSE_DEBOUNCE_MS + 1,
        ));
    visual.run_until_parked();
    assert_eq!(
        view.read_with(&visual, |view, _| view.parse_start_count_for_test()),
        before + 1,
        "一轮连续编辑只允许一次解析"
    );
}

/// 渲染态必须先显示加载态，解析完成后才替换为内容。
#[gpui::test]
fn markdown_rendered_mode_shows_loading_before_document(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "# Title\n");
    visual.refresh().unwrap();
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        visual.debug_bounds("markdown-loading").is_some(),
        "解析未就绪必须显示加载态"
    );
    assert!(
        view.read_with(&visual, |view, _| view.document.is_none()),
        "前置：此刻尚未完成解析"
    );
}

/// 空文档显示明确空态，不渲染空白区域。
#[gpui::test]
fn markdown_empty_document_shows_empty_state(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "");
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    assert!(
        visual.debug_bounds("markdown-empty").is_some(),
        "空文档必须显示空态"
    );
}

/// 解析失败显示封闭错误与显式切换到源码入口。
#[gpui::test]
fn markdown_parse_failure_offers_source_fallback(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "# Title\n");
    draw_until_document_ready(&view, &mut visual);
    view.update(&mut visual, |view, cx| {
        view.set_parse_failure_for_test(true, cx);
    });
    for _ in 0..20 {
        visual.run_until_parked();
        visual.refresh().unwrap();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        if visual.debug_bounds("markdown-parse-failed").is_some() {
            break;
        }
    }
    assert!(
        visual.debug_bounds("markdown-parse-failed").is_some(),
        "解析失败必须显示错误态"
    );
    let button = visual
        .debug_bounds("markdown-switch-source")
        .expect("失败态必须提供切换到源码");
    visual.simulate_click(button.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    assert_eq!(
        view.read_with(&visual, |view, _| view.display_state_for_test().0),
        crate::app_shell::text_view::MarkdownMode::Source,
        "失败态不得自动切模式，点击后才切换"
    );
}

/// 围栏代码块由后台有界任务着色，未知语言不产生语法 span。
#[gpui::test]
fn markdown_fenced_code_highlighting_is_scheduled_for_visible_blocks(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "```rust\nfn main() {}\n```\n");
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..20 {
        visual.run_until_parked();
        if view.read_with(&visual, |view, _| !view.code_highlights.is_empty()) {
            break;
        }
    }
    let highlights = view.read_with(&visual, |view, _| view.code_highlights.clone());
    let spans = highlights.get(&(0, 0)).expect("Rust 围栏代码必须完成着色");
    assert!(
        spans
            .iter()
            .any(|(range, capture)| range == &(0..2) && capture.starts_with("keyword")),
        "高亮必须来自真实语法查询: {spans:?}"
    );
}

fn canonical_dir(path: &std::path::Path) -> CanonicalPath {
    CanonicalPath::new(dunce::canonicalize(path).unwrap()).unwrap()
}

fn local_file_url(path: &std::path::Path) -> String {
    dunce::canonicalize(path)
        .unwrap()
        .to_string_lossy()
        .replace('\\', "/")
}

fn wait_for_image_state<F>(
    view: &gpui::Entity<MarkdownView>,
    visual: &mut gpui::VisualTestContext,
    check: F,
) -> bool
where
    F: Fn(&MarkdownView) -> bool,
{
    for _ in 0..40 {
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        if view.read_with(&*visual, |view, _| check(view)) {
            return true;
        }
    }
    false
}

/// 本地图片授权必须在每次请求时读取当前 grants，授权代次推进后旧位图失效。
#[gpui::test]
fn markdown_local_images_follow_current_grants_and_generation(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let old_root = temp.path().join("old");
    let new_root = temp.path().join("new");
    std::fs::create_dir_all(&old_root).unwrap();
    std::fs::create_dir_all(&new_root).unwrap();
    let old_image = old_root.join("old.png");
    let new_image = new_root.join("new.png");
    image::RgbaImage::from_pixel(1, 1, image::Rgba([1, 2, 3, 255]))
        .save(&old_image)
        .unwrap();
    image::RgbaImage::from_pixel(1, 1, image::Rgba([4, 5, 6, 255]))
        .save(&new_image)
        .unwrap();
    let old_url = local_file_url(&old_image);
    let new_url = local_file_url(&new_image);
    let source = format!("![old]({old_url}) ![new]({new_url})\n");
    let grants = Rc::new(RefCell::new(vec![PathGrant::project_root(canonical_dir(
        &old_root,
    ))]));
    let dynamic = grants.clone();
    let provider: ResourceGrantsProvider = Rc::new(move |_| dynamic.borrow().clone());
    let (view, mut visual) = view_for_source_with_services_and_grants(
        cx,
        &source,
        MarkdownRenderServices::default(),
        provider,
    );
    draw_until_document_ready(&view, &mut visual);
    assert!(
        wait_for_image_state(&view, &mut visual, |view| {
            view.image_loaded_for_test(&old_url) && view.image_failed_for_test(&new_url)
        }),
        "初始项目根授权必须读到旧根图片并拒绝新根图片"
    );

    *grants.borrow_mut() = vec![PathGrant::project_root(canonical_dir(&new_root))];
    crate::app_shell::authorization::advance_generation();
    assert!(
        wait_for_image_state(&view, &mut visual, |view| {
            view.image_loaded_for_test(&new_url)
                && view.image_failed_for_test(&old_url)
                && !view.image_loaded_for_test(&old_url)
        }),
        "授权变化后旧根图片必须失效且新根图片可见"
    );
}

/// 同色换主题仍必须推进视图公式键并清空旧主题位图。
#[gpui::test]
fn markdown_formula_cache_key_tracks_theme_revision_with_unchanged_color(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "$x$\n");
    draw_until_document_ready(&view, &mut visual);
    let color = [10, 20, 30];
    let before_revision = view.read_with(&visual, |view, _| view.theme_revision_for_test());
    let before_key = view.read_with(&visual, |view, _| {
        view.formula_cache_key_for_test("x", false, 18.0, 1.0, color)
    });
    let mut old_border = None;
    visual.update(|window, cx| {
        view.update(cx, |view, _| {
            view.formula_images.insert(before_key, bitmap(1));
            view.formula_blocks
                .insert(before_key, BTreeSet::from([0usize]));
        });
        {
            let theme = gpui_component::Theme::global_mut(cx);
            old_border = Some(theme.border);
            theme.border = gpui::Hsla {
                h: 0.37,
                s: 0.42,
                l: 0.51,
                a: 1.0,
            };
        }
        window.draw(cx).clear(cx);
    });
    let after_revision = view.read_with(&visual, |view, _| view.theme_revision_for_test());
    assert_eq!(
        after_revision,
        before_revision + 1,
        "主题 token 变化必须推进 Markdown 主题 revision"
    );
    let after_key = view.read_with(&visual, |view, _| {
        view.formula_cache_key_for_test("x", false, 18.0, 1.0, color)
    });
    assert_ne!(
        before_key, after_key,
        "主题 revision 变化且颜色不变时必须产生新公式缓存键"
    );
    view.read_with(&visual, |view, _| {
        assert!(!view.formula_images.contains_key(&before_key));
        assert!(!view.formula_blocks.contains_key(&before_key));
    });
    visual.update(|_, cx| {
        if let Some(border) = old_border {
            gpui_component::Theme::global_mut(cx).border = border;
        }
    });
}

/// 长文档 End 必须调度底部实际可见窗口，不能只留下末尾 overscan 块。
#[gpui::test]
fn markdown_end_key_schedules_bottom_visible_blocks(cx: &mut TestAppContext) {
    let source = (0..120)
        .map(|index| format!("paragraph {index}\n\n"))
        .collect::<String>();
    let (view, mut visual) = view_for_source(cx, &source);
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    visual.simulate_keystrokes("end");
    let mut ready = false;
    for _ in 0..40 {
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
        ready = view.read_with(&visual, |view, _| {
            let Some(document) = view.document.as_ref() else {
                return false;
            };
            let count = document.blocks().len();
            count > 80
                && (count.saturating_sub(16)..count).all(|index| {
                    view.renderer
                        .outcome(document.blocks()[index].id())
                        .is_some()
                })
        });
        if ready {
            break;
        }
    }
    assert!(ready, "End 后底部可见块必须全部进入渲染结果");
}

/// 大纲程序化跳转必须在转换内 checkpoint 阅读位置。
#[gpui::test]
fn markdown_programmatic_jump_persists_reading_position(cx: &mut TestAppContext) {
    let mut source = String::from("# Top\n\n");
    for index in 0..60 {
        source.push_str(&format!("paragraph {index}\n\n"));
    }
    source.push_str("# Target\n\n");
    for index in 0..120 {
        source.push_str(&format!("after {index}\n\n"));
    }
    let id = DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let key = markdown_test_view_key(id);
    let store = EditorViewStateStore::transient();
    let (view, mut visual) = view_for_source_with_binding(
        cx,
        &source,
        MarkdownRenderServices::default(),
        Rc::new(|_| Vec::new()),
        key.clone(),
        store.clone(),
    );
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    let target = visual
        .debug_bounds("markdown-heading-1")
        .expect("目标标题按钮必须绘制");
    visual.simulate_click(target.center(), gpui::Modifiers::default());
    visual.run_until_parked();
    let (block_index, _) = view.read_with(&visual, |view, _| view.reading_top_for_test());
    let document = slterm_document::MarkdownDocument::parse(&source);
    let expected = document.headings()[1].block().index();
    assert_eq!(block_index, expected, "大纲点击必须跳到目标标题块");
    let finals = store.final_states();
    assert_eq!(finals.len(), 1, "程序化跳转必须写入阅读位置检查点");
    assert_eq!(finals[0].0, key);
    let (_, state) = finals.into_iter().next().unwrap();
    let decoded: MarkdownViewState = serde_json::from_value(state.into_state()).unwrap();
    assert_eq!(
        decoded.reading().resolve(&document).item_ix,
        expected,
        "持久阅读位置必须指向跳转目标块"
    );
}

/// 编辑到达后，旧 revision 的在途查找回执不得写入新搜索状态。
#[gpui::test]
fn markdown_stale_search_receipt_is_rejected_after_revision_change(cx: &mut TestAppContext) {
    let (view, mut visual) = view_for_source(cx, "alpha\n");
    draw_until_document_ready(&view, &mut visual);
    visual.update(|window, cx| {
        window.draw(cx).clear(cx);
        view.read(cx).focus_handle(cx).focus(window, cx);
    });
    visual.simulate_keystrokes("ctrl-f");
    visual.simulate_input("alpha");
    visual.run_until_parked();
    let (old_revision, old_generation, old_matches) = view.read_with(&visual, |view, _| {
        let search = view.search.as_ref().expect("查找栏必须打开");
        (view.revision, search.generation, search.matches.len())
    });
    assert_eq!(old_matches, 1, "旧正文必须完成一次匹配");
    let stale_matches = slterm_document::MarkdownDocument::parse("alpha\n").find_literal("alpha");
    assert_eq!(stale_matches.len(), 1);
    visual.update(|_, cx| {
        view.update(cx, |view, _| {
            let snapshot = DocumentTextSnapshot {
                text: Rope::from_str("beta\n"),
                revision: view.revision + 1,
                text_state: TextStateId::from_uuid(Uuid::now_v7()).unwrap(),
                read_only: false,
                manual_read_only: false,
                inherently_read_only: false,
                encoding: slterm_document::TextEncoding::default(),
            };
            view.adopt_snapshot(snapshot, view.location.clone());
        });
    });
    view.read_with(&visual, |view, _| {
        let search = view.search.as_ref().expect("查找栏保持打开");
        assert_eq!(
            search.generation,
            old_generation.wrapping_add(1),
            "快照采纳必须推进搜索代次使在途任务失效"
        );
        assert!(search.matches.is_empty(), "旧匹配必须立即清空");
        assert_eq!(search.active, None);
    });
    visual.update(|_, cx| {
        view.update(cx, |view, cx| {
            assert!(
                !view.apply_search_receipt(
                    old_revision,
                    old_generation,
                    "alpha",
                    stale_matches.clone(),
                    cx
                ),
                "旧 revision 与旧代次回执必须拒绝"
            );
            let current_generation = view.search.as_ref().unwrap().generation;
            assert!(
                !view.apply_search_receipt(
                    old_revision,
                    current_generation,
                    "alpha",
                    stale_matches.clone(),
                    cx
                ),
                "旧 revision 回执即使代次匹配也必须拒绝"
            );
            assert!(
                !view.apply_search_receipt(
                    view.revision,
                    old_generation,
                    "alpha",
                    stale_matches.clone(),
                    cx
                ),
                "旧代次回执即使 revision 匹配也必须拒绝"
            );
        });
    });
    view.read_with(&visual, |view, _| {
        assert!(
            view.search
                .as_ref()
                .is_some_and(|search| search.matches.is_empty() && search.active.is_none()),
            "陈旧回执不得写入新 revision 搜索状态"
        );
    });
}

/// 引用与列表项内围栏代码同样按 LanguageId 着色。
#[gpui::test]
fn nested_quote_and_list_code_blocks_use_language_highlights(cx: &mut TestAppContext) {
    for source in [
        "> ```rust\n> fn main() {}\n> ```\n",
        "- item\n\n  ```rust\n  fn main() {}\n  ```\n",
    ] {
        let (view, mut visual) = view_for_source(cx, source);
        draw_until_document_ready(&view, &mut visual);
        let accent = view.read_with(&visual, |_, cx| cx.theme().accent);
        let mut highlighted = false;
        for _ in 0..40 {
            visual.run_until_parked();
            visual.update(|window, cx| {
                window.draw(cx).clear(cx);
            });
            visual.run_until_parked();
            let has_spans = view.read_with(&visual, |view, _| {
                view.code_highlights.contains_key(&(0, 0))
            });
            let runs = super::render::painted_runs_for_test();
            if has_spans
                && runs
                    .iter()
                    .any(|(text, color)| text == "fn" && *color == accent)
            {
                highlighted = true;
                break;
            }
        }
        assert!(highlighted, "嵌套围栏代码块必须按语言高亮: {source:?}");
    }
}

struct CountingMarkdownDecoder(Arc<AtomicUsize>);

impl crate::app_shell::markdown::local_resource::MarkdownImageDecode for CountingMarkdownDecoder {
    fn decode(
        &self,
        bytes: &[u8],
        kind: crate::app_shell::markdown::decoder::MarkdownImageKind,
    ) -> Result<image::RgbaImage, crate::app_shell::markdown::MarkdownResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        crate::app_shell::markdown::decoder::BoundedMarkdownImageDecoder::decode(bytes, kind)
    }
}

fn image_services_with_counter(calls: Arc<AtomicUsize>) -> MarkdownRenderServices {
    let images =
        crate::app_shell::markdown::local_resource::MarkdownImageService::with_dependencies(
            Arc::new(crate::platform::document_paths::SystemDocumentPathResolver),
            Arc::new(CountingMarkdownDecoder(calls)),
            1024 * 1024,
        );
    MarkdownRenderServices {
        images: Arc::new(std::sync::Mutex::new(images)),
        formulas: None,
    }
}

/// closed details 的内部本地图片不得触发 any 解码或资源登记；open 后才加载。
#[gpui::test]
fn closed_details_skips_local_image_decode_until_opened(cx: &mut TestAppContext) {
    let temp = tempfile::tempdir().unwrap();
    let image_path = temp.path().join("hidden.png");
    image::RgbaImage::from_pixel(1, 1, image::Rgba([9, 8, 7, 255]))
        .save(&image_path)
        .unwrap();
    let url = local_file_url(&image_path);
    let root = PathGrant::project_root(canonical_dir(temp.path()));
    let provider: ResourceGrantsProvider = Rc::new(move |_| vec![root.clone()]);

    let closed_source = format!("<details><summary>S</summary><img src=\"{url}\"></details>\n");
    let calls = Arc::new(AtomicUsize::new(0));
    let (view, mut visual) = view_for_source_with_services_and_grants(
        cx,
        &closed_source,
        image_services_with_counter(calls.clone()),
        provider.clone(),
    );
    draw_until_document_ready(&view, &mut visual);
    for _ in 0..6 {
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.draw(cx).clear(cx);
        });
        visual.run_until_parked();
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "closed details 不得触发本地图片解码"
    );
    view.read_with(&visual, |view, _| {
        assert!(
            view.image_blocks.is_empty(),
            "closed details 图片不得进入资源登记: {:?}",
            view.image_blocks
        );
    });

    let open_source = format!("<details open><summary>S</summary><img src=\"{url}\"></details>\n");
    let open_calls = Arc::new(AtomicUsize::new(0));
    let (open_view, mut open_visual) = view_for_source_with_services_and_grants(
        cx,
        &open_source,
        image_services_with_counter(open_calls.clone()),
        provider,
    );
    draw_until_document_ready(&open_view, &mut open_visual);
    assert!(
        wait_for_image_state(&open_view, &mut open_visual, |view| {
            view.image_loaded_for_test(&url)
        }),
        "open details 图片必须可加载"
    );
    assert!(
        open_calls.load(Ordering::SeqCst) >= 1,
        "open details 图片必须真实解码"
    );
}
