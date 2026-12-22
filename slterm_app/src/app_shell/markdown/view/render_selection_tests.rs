use std::str::FromStr;
use std::sync::Arc;

use gpui::{
    AppContext as _, Entity, Modifiers, MouseButton, Render, TestAppContext, VisualTestContext,
};
use slterm_document::{MarkdownBlockKind, SyntaxHighlighter};
use slterm_workspace::ViewKey;

use super::*;
use crate::app_shell::markdown::MarkdownRenderServices;

fn bitmap(red: u8) -> std::sync::Arc<gpui::RenderImage> {
    std::sync::Arc::new(gpui::RenderImage::new([image::Frame::new(
        image::RgbaImage::from_pixel(1, 1, image::Rgba([red, 0, 0, 255])),
    )]))
}

struct SelectionHost {
    view: Entity<MarkdownView>,
    document: MarkdownDocument,
}

impl Render for SelectionHost {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        PAINTED_RUNS.with(|runs| runs.borrow_mut().clear());
        let owner = self.view.downgrade();
        let copy_owner = owner.clone();
        let focus = self.view.read(cx).focus_handle(cx);
        let block = self.document.blocks().first().unwrap();
        let mut code_highlights = HashMap::new();
        if let MarkdownBlockKind::Code(code) = block.kind()
            && code.language() != slterm_document::LanguageId::PlainText
            && let Ok(highlighter) = SyntaxHighlighter::new(code.language())
            && let Ok(spans) = highlighter.highlight_source(code.language(), code.source())
        {
            code_highlights.insert(
                (0, 0),
                spans
                    .into_iter()
                    .map(|span| (span.range(), span.capture().to_owned()))
                    .collect(),
            );
        }
        // 全部块走生产 render_block 路径，纯文本块内部仍是 rich_text
        let content = render_block(
            block,
            &self.document,
            0,
            1.0,
            &RefCell::default(),
            &code_highlights,
            &owner,
            window,
            cx,
        );
        div()
            .size_full()
            .key_context("MarkdownView")
            .track_focus(&focus)
            .on_action(
                move |_: &gpui_component::input::Copy, _, cx: &mut App| {
                    let _ = copy_owner.update(cx, |view, cx| view.copy_rendered_selection(cx));
                },
            )
            .child(content)
    }
}

fn selection_view(cx: &mut TestAppContext, source: &str) -> Entity<MarkdownView> {
    cx.update(|cx| {
        gpui_component::init(cx);
        cx.set_global(Settings::default());
        crate::app_shell::theme::apply_dark_theme(cx);
        crate::app_shell::markdown::init(cx);
        cx.write_to_clipboard(gpui::ClipboardItem::new_string("sentinel".to_owned()));
    });
    let document_id =
        slterm_document::DocumentId::from_str("018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2a").unwrap();
    let mut registry = slterm_document::DocumentRegistry::new();
    registry
        .open(
            document_id,
            slterm_path::ResolvedPath::new(
                slterm_path::CanonicalPath::new("D:/work/selection.md").unwrap(),
                None,
            ),
            ropey::Rope::from_str(source),
            slterm_document::TextStateId::from_uuid(uuid::Uuid::now_v7()).unwrap(),
            Arc::from(source.as_bytes()),
            slterm_document::DocumentMetadata::default(),
        )
        .unwrap();
    let session = registry.session(document_id).unwrap().clone();
    cx.new(|cx| {
        MarkdownView::new(
            &session,
            Box::new(|_, _, _| unreachable!("只读选择不得编辑正文")),
            None,
            MarkdownRenderServices::default(),
            std::rc::Rc::new(|_| Vec::new()),
            crate::app_shell::text_view::DocumentViewStateBinding::new(
                ViewKey::Markdown {
                    project_id: slterm_workspace::ProjectId::from_str(
                        "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b",
                    )
                    .unwrap(),
                    document_id,
                },
                crate::app_shell::text_view::EditorViewStateStore::transient(),
            ),
            cx,
        )
    })
}

fn open_selection_window(
    cx: &mut TestAppContext,
    view: Entity<MarkdownView>,
    source: &str,
) -> VisualTestContext {
    cx.run_until_parked();
    let document = MarkdownDocument::parse(source);
    let window = cx.open_window(gpui::size(px(800.0), px(600.0)), |_, _| SelectionHost {
        view,
        document,
    });
    let mut window = VisualTestContext::from_window(window.into(), cx);
    window.run_until_parked();
    window.refresh().unwrap();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window
}

fn drag_copy_first_two_characters(
    window: &mut VisualTestContext,
    view: &Entity<MarkdownView>,
    selector: &'static str,
) {
    let bounds = window.debug_bounds(selector).unwrap();
    assert!(bounds.size.width > px(0.0));
    let layout_id = selector.strip_prefix("markdown-selection-").unwrap();
    let start = view
        .read_with(window, |view, _| view.selection_position_for_test(layout_id, 0))
        .unwrap();
    let end = view
        .read_with(window, |view, _| view.selection_position_for_test(layout_id, 2))
        .unwrap();

    assert_eq!(
        view.read_with(window, |view, _| view.selection_hit_for_test(layout_id, start)),
        Some(0)
    );
    let local_end = view.read_with(window, |view, _| {
        view.selection_local_hit_for_test(layout_id, end)
    });
    assert!(
        matches!(local_end, Ok(2) | Err(2)),
        "实际局部命中={local_end:?}, start={start:?}, end={end:?}"
    );
    assert_eq!(
        view.read_with(window, |view, _| view.selection_hit_for_test(layout_id, end)),
        Some(2)
    );
    window.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
    window.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    assert_eq!(
        view.read_with(window, |view, _| view.selection_range_for_test()),
        Some(0..2),
        "鼠标拖选必须覆盖实际可见文本"
    );
    window.refresh().unwrap();
    window.update(|window, cx| {
        window.draw(cx).clear(cx);
    });
    window.simulate_keystrokes("ctrl-shift-c");
}




#[gpui::test]
fn markdown_code_block_drag_selection_copies_visible_source(cx: &mut TestAppContext) {
    let source = "```rust\nold\n```\n";
    let view = selection_view(cx, source);
    let mut window = open_selection_window(cx, view.clone(), source);
    drag_copy_first_two_characters(&mut window, &view, "markdown-selection-markdown-code-0");
    assert_eq!(
        cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("ol".to_owned()),
        "代码块拖选必须复制真实可见源码"
    );
}

/// 行内图片必须留在文本流中：前后文本独立成段，图片盒子位于两者之间同一行。
/// 多 span 高亮代码块上的任意点击都必须保留全部 run，不能触发 with_runs 断言。
#[gpui::test]
fn markdown_highlighted_code_block_click_selection_stays_alive(cx: &mut TestAppContext) {
    let source = "```rust\nfn main() {}\n```\n";
    let view = selection_view(cx, source);
    let mut window = open_selection_window(cx, view.clone(), source);
    drag_copy_first_two_characters(&mut window, &view, "markdown-selection-markdown-code-0");
    assert_eq!(
        cx.update(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("fn".to_owned()),
        "高亮代码块拖选必须复制真实源码"
    );
}






/// 安全 HTML 块：结构、srcset 首个候选与链接点击都必须在真实渲染路径上生效。
#[gpui::test]
fn safe_html_block_renders_details_image_and_clickable_link(cx: &mut TestAppContext) {
    let source = r#"<details open><summary>More</summary><img src="https://example.invalid/fallback.png" srcset="https://example.invalid/a.png 1x, https://example.invalid/b.png 2x" alt="图" width="10" height="20"><a href="https://example.com/html-link">go</a></details>
"#;
    let view = selection_view(cx, source);
    let mut window = open_selection_window(cx, view.clone(), source);
    assert!(
        window.debug_bounds("markdown-html-0-details").is_some(),
        "details 必须渲染为独立结构块"
    );
    assert!(
        window.debug_bounds("markdown-html-image-1").is_some(),
        "图片必须渲染为行内盒子"
    );
    let consumed = view.read_with(&window, |view, _| {
        view.image_blocks.keys().cloned().collect::<Vec<_>>()
    });
    assert!(
        consumed.contains(&"https://example.invalid/a.png".to_owned()),
        "必须消费 srcset 的首个候选: {consumed:?}"
    );
    assert!(
        !consumed.contains(&"https://example.invalid/fallback.png".to_owned())
            && !consumed.contains(&"https://example.invalid/b.png".to_owned()),
        "未选中的候选不得被请求: {consumed:?}"
    );
    let opened = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = opened.clone();
    let _subscription = cx.update(|cx| {
        cx.subscribe(&view, move |_, event: &MarkdownViewEvent, _| {
            if let MarkdownViewEvent::OpenLink(link) = event {
                sink.borrow_mut().push(link.url().to_owned());
            }
        })
    });
    let link = window
        .debug_bounds("markdown-html-link-0")
        .expect("HTML 链接必须可定位");
    window.simulate_click(link.center(), Modifiers::default());
    assert_eq!(
        opened.borrow().as_slice(),
        ["https://example.com/html-link".to_owned()],
        "HTML 块内链接必须可点击"
    );
}



/// 嵌套 details 与同 URL 链接在块内必须产生唯一选择器与文本 ID。
#[gpui::test]
fn nested_details_and_duplicate_links_keep_unique_ids(cx: &mut TestAppContext) {
    let source = r#"<details open><summary>S</summary><details open><summary>N</summary><a href="https://example.com/in">inner</a><sub>inner</sub></details><a href="https://example.com/out">outer</a><a href="https://example.com/out">outer2</a><sub>outer</sub></details>
"#;
    let view = selection_view(cx, source);
    let mut window = open_selection_window(cx, view.clone(), source);
    for selector in [
        "markdown-html-0-details",
        "markdown-html-0-d1-details",
        "markdown-html-0-d1-content-text-2-script",
        "markdown-html-0-content-text-3-script",
        "markdown-html-link-0",
        "markdown-html-link-1",
        "markdown-html-link-1-1",
    ] {
        assert!(
            window.debug_bounds(selector).is_some(),
            "嵌套 details/重复链接必须拥有唯一可定位 ID: {selector}"
        );
    }
}

