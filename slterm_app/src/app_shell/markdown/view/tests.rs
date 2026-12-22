use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{AppContext as _, EntityInputHandler as _, TestAppContext};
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
