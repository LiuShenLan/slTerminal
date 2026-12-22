use std::rc::Rc;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{AppContext as _, TestAppContext};
use ropey::Rope;
use slterm_document::{DocumentId, DocumentMetadata, DocumentRegistry, TextStateId};
use slterm_path::{CanonicalPath, ResolvedPath};
use slterm_workspace::{ProjectId, ViewKey};
use uuid::Uuid;

use super::{MarkdownRenderServices, MarkdownView, ResourceGrantsProvider};
use crate::app_shell::text_view::{
    DocumentTextSnapshot, DocumentViewStateBinding, EditorViewStateStore,
};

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
