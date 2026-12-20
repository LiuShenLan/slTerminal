//! Markdown 双态生产视图。

mod code_highlights;
mod html;
mod range_guard;
mod render;
mod resources;
mod search;
mod selection;

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use gpui::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, FocusHandle, Focusable,
    IntoElement, ListAlignment, ListState, Render, ScrollHandle, Subscription, Task, Window, px,
};
use gpui_component::ActiveTheme as _;
use ropey::{LineType, Rope};
use slterm_document::{
    DocumentId, DocumentSession, EditTransaction, LanguageId, MarkdownDocument, MarkdownLink,
    SyntaxHighlighter,
};
use slterm_path::{PathGrant, ResolvedPath};
use slterm_workspace::ViewKey;

use super::progressive::{
    BlockCompletion, MarkdownRenderDecision, MarkdownRenderGate, ProgressiveMarkdownRenderer,
};
use crate::app_shell::text_view::{
    DocumentEditSink, DocumentSyntax, DocumentTextEvent, DocumentTextSnapshot, DocumentTextView,
    DocumentViewStateBinding, EditorViewStateLease, EditorViewStateStore, MarkdownMode,
    MarkdownReadingPosition, MarkdownViewState,
};
use code_highlights::CodeHighlights;

#[derive(Clone)]
pub(crate) struct MarkdownRenderServices {
    images: Arc<Mutex<super::local_resource::MarkdownImageService>>,
    formulas: Option<Arc<Mutex<super::formula::FormulaBitmapCache>>>,
}

impl Default for MarkdownRenderServices {
    fn default() -> Self {
        let formulas = super::formula::FormulaBitmapCache::new()
            .map(|cache| Arc::new(Mutex::new(cache)))
            .map_err(|error| log::warn!("Markdown 公式位图缓存不可用: {error:?}"))
            .ok();
        Self {
            images: Arc::new(Mutex::new(
                super::local_resource::MarkdownImageService::default(),
            )),
            formulas,
        }
    }
}

pub(crate) enum MarkdownViewEvent {
    Save,
    SaveAs,
    OpenLink(MarkdownLink),
}

/// 共享编辑合并窗口：连续输入只触发一次全文解析。
pub(crate) const MARKDOWN_PARSE_DEBOUNCE_MS: u64 = 120;
/// 围栏代码块单块与整篇高亮预算；超限保持纯文本。
const MARKDOWN_CODE_HIGHLIGHT_MAX_BYTES: usize = 256 * 1024;
const MARKDOWN_CODE_HIGHLIGHT_TOTAL_BYTES: usize = 1024 * 1024;

impl EventEmitter<MarkdownViewEvent> for MarkdownView {}

/// 渲染态键盘滚动的步进粒度。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum KeyboardScroll {
    LineUp,
    LineDown,
    PageUp,
    PageDown,
    Top,
    Bottom,
}

/// 本地资源授权提供者：每次资源请求实时读取当前项目/Agent 根授权。
pub(crate) type ResourceGrantsProvider = Rc<dyn Fn(&App) -> Vec<PathGrant>>;

#[derive(Clone, PartialEq)]
struct MarkdownThemeFingerprint {
    foreground: gpui::Hsla,
    muted_foreground: gpui::Hsla,
    link: gpui::Hsla,
    selection: gpui::Hsla,
    border: gpui::Hsla,
    muted: gpui::Hsla,
    background: gpui::Hsla,
    mono_font_family: gpui::SharedString,
    formula_color: [u8; 3],
}

/// 两态只持同一份 Session 快照；渲染态没有源码编辑入口。
pub(crate) struct MarkdownView {
    document_id: DocumentId,
    location: ResolvedPath,
    text: Rope,
    revision: u64,
    read_only: bool,
    source: Entity<DocumentTextView>,
    render_services: MarkdownRenderServices,
    resource_grants: ResourceGrantsProvider,
    resource_generation: u64,
    images: HashMap<String, Arc<gpui::RenderImage>>,
    image_blocks: HashMap<String, BTreeSet<usize>>,
    image_failures: HashSet<String>,
    image_tasks: HashMap<String, (u64, Task<()>)>,
    remote_image_generations: HashMap<String, u64>,
    formula_images: HashMap<[u8; 32], Arc<gpui::RenderImage>>,
    formula_blocks: HashMap<[u8; 32], BTreeSet<usize>>,
    formula_failures: HashSet<[u8; 32]>,
    /// 连续失败次数；只作有界自动重试闸门，不进入持久状态。
    formula_attempts: std::collections::HashMap<[u8; 32], u32>,
    formula_tasks: HashMap<[u8; 32], (u64, Task<()>)>,
    /// 公式位图最近一次的界面缩放位模式；变化时释放旧缩放结果。
    formula_scale_bits: u32,
    theme_fingerprint: Option<MarkdownThemeFingerprint>,
    theme_revision: u64,
    next_resource_id: u64,
    focused_link: Option<MarkdownLink>,
    mode: MarkdownMode,
    allow_large_document: bool,
    outline: bool,
    zoom: u16,
    document: Option<Arc<MarkdownDocument>>,
    document_revision: Option<u64>,
    pending_fragment: Option<(u64, String)>,
    parse_task: Option<Task<()>>,
    parse_debounce: Option<Task<()>>,
    parse_serial: u64,
    parse_in_flight: Option<u64>,
    parse_failed: bool,
    code_highlights: CodeHighlights,
    code_highlight_task: Option<Task<()>>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    parse_starts: u64,
    #[cfg(all(test, feature = "gpui-test-support"))]
    parse_failure_for_test: bool,
    render_task: Option<Task<()>>,
    renderer: ProgressiveMarkdownRenderer,
    snapshot_window: std::ops::Range<usize>,
    scroll: ListState,
    block_scrolls: Rc<RefCell<HashMap<usize, ScrollHandle>>>,
    text_layouts: Rc<RefCell<HashMap<String, selection::TextLayoutRecord>>>,
    selection: Option<selection::MarkdownSelection>,
    search: Option<search::MarkdownSearch>,
    selecting: bool,
    view_key: ViewKey,
    view_states: EditorViewStateStore,
    view_lease: EditorViewStateLease,
    focus: FocusHandle,
    _source_subscription: Subscription,
}

impl MarkdownView {
    pub(crate) fn new(
        session: &DocumentSession,
        edit_sink: DocumentEditSink,
        syntax: Option<Rc<std::cell::RefCell<DocumentSyntax>>>,
        render_services: MarkdownRenderServices,
        resource_grants: ResourceGrantsProvider,
        view_state: DocumentViewStateBinding,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let restored = view_state
            .view_states()
            .markdown_state(view_state.view_key());
        let snapshot = DocumentTextSnapshot::from_session(session);
        let focus = cx.focus_handle().tab_stop(true);
        let source = cx.new(|cx| {
            DocumentTextView::new_with_binding(
                session,
                edit_sink,
                LanguageId::Markdown,
                false,
                syntax,
                view_state.clone(),
                cx,
            )
        });
        source.update(cx, |source, _| source.share_focus(focus.clone()));
        let source_subscription = cx.subscribe(&source, |_, _, event, cx| {
            if matches!(event, DocumentTextEvent::Save) {
                cx.emit(MarkdownViewEvent::Save);
            }
        });
        let scroll = ListState::new(0, ListAlignment::Top, crate::app_shell::ui_scale::px(500.0));
        let owner = cx.entity().downgrade();
        scroll.set_scroll_handler(move |event, _, cx| {
            let _ = owner.update(cx, |view, cx| {
                view.schedule_blocks(event.visible_range.clone(), cx);
            });
            if event.is_scrolled {
                // 滚动回调持有 ListState 的可变借用；阅读位置必须延迟到借用释放后读取。
                let owner = owner.clone();
                cx.defer(move |cx| {
                    let _ = owner.update(cx, |view, _| view.persist_state());
                });
            }
        });
        let (view_key, view_states, view_lease) = view_state.into_parts();
        let mut view = Self {
            document_id: session.id(),
            location: session.location().clone(),
            text: snapshot.text,
            revision: snapshot.revision,
            read_only: snapshot.read_only,
            source,
            render_services,
            resource_grants,
            resource_generation: crate::app_shell::authorization::current_generation(),
            images: HashMap::new(),
            image_blocks: HashMap::new(),
            image_failures: HashSet::new(),
            image_tasks: HashMap::new(),
            remote_image_generations: HashMap::new(),
            formula_images: HashMap::new(),
            formula_blocks: HashMap::new(),
            formula_failures: HashSet::new(),
            formula_attempts: std::collections::HashMap::new(),
            formula_tasks: HashMap::new(),
            formula_scale_bits: crate::app_shell::ui_scale::ui_scale_bits(),
            theme_fingerprint: None,
            theme_revision: 0,
            next_resource_id: 0,
            focused_link: None,
            mode: restored.mode(),
            allow_large_document: false,
            outline: restored.outline_visible(),
            zoom: restored.zoom(),
            document: None,
            document_revision: None,
            pending_fragment: None,
            parse_task: None,
            parse_debounce: None,
            parse_serial: 0,
            parse_in_flight: None,
            parse_failed: false,
            code_highlights: HashMap::new(),
            code_highlight_task: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            parse_starts: 0,
            #[cfg(all(test, feature = "gpui-test-support"))]
            parse_failure_for_test: false,
            render_task: None,
            renderer: ProgressiveMarkdownRenderer::default(),
            snapshot_window: 0..0,
            scroll,
            block_scrolls: Rc::default(),
            text_layouts: Rc::default(),
            selection: None,
            search: None,
            selecting: false,
            view_key,
            view_states,
            view_lease,
            focus,
            _source_subscription: source_subscription,
        };
        if view.mode == MarkdownMode::Render {
            view.schedule_parse(cx);
        }
        view
    }

    fn effective_mode(&self) -> MarkdownRenderDecision {
        MarkdownRenderGate::evaluate(
            self.text.len(),
            self.text.len_lines(LineType::LF),
            self.mode,
            self.allow_large_document,
        )
    }

    /// 面板隐藏时停止派生解析；在途任务丢弃即取消，可见后由 AppRoot 重新投递最新快照。
    pub(crate) fn cancel_pending(&mut self) {
        self.parse_task = None;
        self.parse_debounce = None;
        self.parse_in_flight = None;
        self.render_task = None;
        self.code_highlight_task = None;
        self.code_highlights.clear();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn revision_for_test(&self) -> u64 {
        self.revision
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn text_for_test(&self) -> String {
        self.text.to_string()
    }

    /// 共享编辑合并：窗口内只保留最新 revision，到点后最多启动一次解析。
    fn schedule_shared_edit_parse(&mut self, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            return;
        }
        self.parse_debounce = None;
        let target = cx.entity().downgrade();
        self.parse_debounce = Some(cx.spawn(async move |_, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(MARKDOWN_PARSE_DEBOUNCE_MS))
                .await;
            let _ = target.update(cx, |view, cx| {
                view.parse_debounce = None;
                view.schedule_parse(cx);
            });
        }));
    }

    fn schedule_parse(&mut self, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            return;
        }
        let revision = self.revision;
        if self.parse_in_flight == Some(revision) {
            return;
        }
        // 立即路径（可见转换、模式切换）取消尚未到点的合并窗口。
        self.parse_debounce = None;
        self.parse_serial = self.parse_serial.wrapping_add(1);
        let serial = self.parse_serial;
        self.parse_in_flight = Some(revision);
        self.parse_failed = false;
        #[cfg(all(test, feature = "gpui-test-support"))]
        {
            self.parse_starts += 1;
        }
        #[cfg(all(test, feature = "gpui-test-support"))]
        let parse_failure = self.parse_failure_for_test;
        #[cfg(not(all(test, feature = "gpui-test-support")))]
        let parse_failure = false;
        // 前台只复制 Rope 句柄；全文转换与解析都在后台执行。
        let source = self.text.clone();
        let parse = cx.background_executor().spawn(async move {
            if parse_failure {
                return None;
            }
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                MarkdownDocument::parse(&source.to_string())
            }))
            .ok()
        });
        self.parse_task = Some(cx.spawn(async move |this, cx| {
            let document = parse.await;
            let _ = this.update(cx, |view, cx| {
                if view.parse_serial == serial {
                    view.parse_task = None;
                    view.parse_in_flight = None;
                }
                if view.revision != revision || view.mode != MarkdownMode::Render {
                    return;
                }
                let Some(document) = document else {
                    view.parse_failed = true;
                    cx.notify();
                    return;
                };
                view.parse_failed = false;
                let restore = view
                    .view_states
                    .markdown_state(&view.view_key)
                    .reading()
                    .clone();
                view.scroll.reset(document.blocks().len());
                view.scroll.scroll_to(restore.resolve(&document));
                view.renderer.cancel();
                view.block_scrolls.borrow_mut().clear();
                // 选区绑定旧文档的可见文本偏移；新 revision 到达时必须失效。
                view.selection = None;
                view.selecting = false;
                view.document = Some(Arc::new(document));
                view.document_revision = Some(revision);
                view.schedule_code_highlights(cx);
                if let Some((fragment_revision, fragment)) = view.pending_fragment.take()
                    && fragment_revision == view.revision
                    && let Some(block) = view
                        .document
                        .as_ref()
                        .and_then(|document| document.resolve_anchor(&fragment))
                {
                    view.scroll_to_block(block, cx);
                }
                view.refresh_search(cx);
                view.schedule_from_scroll_top(cx);
                cx.notify();
            });
        }));
    }

    pub(crate) fn relocate(&mut self, location: ResolvedPath, cx: &mut Context<'_, Self>) {
        self.location = location;
        self.images.clear();
        self.image_blocks.clear();
        self.image_failures.clear();
        self.image_tasks.clear();
        cx.notify();
    }

    /// 围栏代码块按块有界后台着色；顶层与嵌套块按块内序号统一收集。
    fn schedule_code_highlights(&mut self, cx: &mut Context<'_, Self>) {
        self.code_highlight_task = None;
        self.code_highlights.clear();
        let Some(document) = self.document.clone() else {
            return;
        };
        let revision = self.revision;
        let requests = code_highlights::collect(&document);
        if requests.is_empty() {
            return;
        }
        let highlights = cx.background_executor().spawn(async move {
            let mut out = Vec::new();
            for request in requests {
                let Ok(highlighter) = SyntaxHighlighter::new(request.language) else {
                    continue;
                };
                let Ok(spans) = highlighter.highlight_source(request.language, &request.source)
                else {
                    continue;
                };
                out.push((
                    request.key,
                    spans
                        .into_iter()
                        .map(|span| (span.range(), span.capture().to_owned()))
                        .collect::<Vec<_>>(),
                ));
            }
            out
        });
        self.code_highlight_task = Some(cx.spawn(async move |this, cx| {
            let result = highlights.await;
            let _ = this.update(cx, |view, cx| {
                if view.revision != revision {
                    return;
                }
                view.code_highlights = result.into_iter().collect();
                cx.notify();
            });
        }));
    }

    fn schedule_blocks(&mut self, visible: std::ops::Range<usize>, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            return;
        }
        let Some(document) = self.document.clone() else {
            return;
        };
        self.render_task = None;
        self.snapshot_window = visible.clone();
        self.prune_resources(visible.clone(), 4);
        self.renderer
            .schedule(self.revision, &self.text, &document, visible, 4);
        self.spawn_render_batch(cx);
    }

    fn spawn_render_batch(&mut self, cx: &mut Context<'_, Self>) {
        let tasks = self.renderer.next_chunk(16);
        if tasks.is_empty() {
            return;
        }
        let background = cx.background_executor().spawn(async move {
            tasks
                .into_iter()
                .map(|task| {
                    BlockCompletion::success(
                        &task,
                        task.document_revision(),
                        task.render_generation(),
                    )
                })
                .collect::<Vec<_>>()
        });
        self.render_task = Some(cx.spawn(async move |this, cx| {
            let completions = background.await;
            let _ = this.update(cx, |view, cx| {
                view.render_task = None;
                for completion in completions {
                    view.renderer.complete(completion);
                }
                view.spawn_render_batch(cx);
                cx.notify();
            });
        }));
    }

    /// 只同步只读与编码元数据，不重建渲染、正文或选区。
    pub(crate) fn apply_document_metadata(
        &mut self,
        session: &DocumentSession,
        cx: &mut Context<'_, Self>,
    ) {
        self.read_only = session.is_read_only();
        self.source
            .update(cx, |source, cx| source.apply_document_metadata(session, cx));
        cx.notify();
    }

    pub(crate) fn apply_snapshot(&mut self, session: &DocumentSession, cx: &mut Context<'_, Self>) {
        let snapshot = DocumentTextSnapshot::from_session(session);
        self.adopt_snapshot(snapshot, session.location().clone());
        self.source
            .update(cx, |source, cx| source.apply_snapshot(session, cx));
        self.schedule_parse(cx);
        cx.notify();
    }

    pub(crate) fn apply_edit_snapshot(
        &mut self,
        session: &DocumentSession,
        transaction: &EditTransaction,
        origin: EntityId,
        cx: &mut Context<'_, Self>,
    ) {
        let snapshot = DocumentTextSnapshot::from_session(session);
        self.adopt_snapshot(snapshot, session.location().clone());
        if self.source.entity_id() != origin {
            self.source.update(cx, |source, cx| {
                source.apply_edit_snapshot(session, transaction, cx);
            });
        }
        self.schedule_shared_edit_parse(cx);
        cx.notify();
    }

    fn adopt_snapshot(&mut self, snapshot: DocumentTextSnapshot, location: ResolvedPath) {
        self.image_tasks.clear();
        self.formula_tasks.clear();
        self.images.clear();
        self.formula_images.clear();
        self.image_failures.clear();
        self.formula_failures.clear();
        self.formula_attempts.clear();
        self.selection = None;
        self.focused_link = None;
        if let Some(search) = &mut self.search {
            search.invalidate();
        }
        self.selecting = false;
        self.text_layouts.borrow_mut().clear();
        self.text = snapshot.text;
        self.revision = snapshot.revision;
        self.read_only = snapshot.read_only;
        self.location = location;
    }

    fn toggle_outline(&mut self, cx: &mut Context<'_, Self>) {
        self.outline = !self.outline;
        self.persist_state();
        cx.notify();
    }

    fn set_zoom(&mut self, zoom: u16, cx: &mut Context<'_, Self>) {
        self.zoom = MarkdownViewState::default().with_zoom(zoom).zoom();
        self.formula_tasks.clear();
        self.formula_images.clear();
        self.formula_blocks.clear();
        self.formula_failures.clear();
        self.formula_attempts.clear();
        self.persist_state();
        cx.notify();
    }

    fn zoom_in(&mut self, cx: &mut Context<'_, Self>) {
        let zoom = MarkdownViewState::default()
            .with_zoom(self.zoom)
            .zoom_in()
            .zoom();
        self.set_zoom(zoom, cx);
    }

    fn zoom_out(&mut self, cx: &mut Context<'_, Self>) {
        let zoom = MarkdownViewState::default()
            .with_zoom(self.zoom)
            .zoom_out()
            .zoom();
        self.set_zoom(zoom, cx);
    }

    fn zoom_reset(&mut self, cx: &mut Context<'_, Self>) {
        self.set_zoom(1_000, cx);
    }

    fn zoom_wheel(&mut self, event: &gpui::ScrollWheelEvent, cx: &mut Context<'_, Self>) {
        if self.mode != MarkdownMode::Render || !event.modifiers.control {
            cx.propagate();
            return;
        }
        let delta = event
            .delta
            .pixel_delta(crate::app_shell::ui_scale::px(16.0))
            .y
            .as_f32();
        if !delta.is_finite() || delta == 0.0 {
            return;
        }
        if delta > 0.0 {
            self.zoom_in(cx);
        } else {
            self.zoom_out(cx);
        }
    }

    fn allow_large_document(&mut self, cx: &mut Context<'_, Self>) {
        self.allow_large_document = true;
        self.schedule_parse(cx);
        cx.notify();
    }

    pub(crate) fn scroll_to_block(
        &mut self,
        block: slterm_document::BlockId,
        cx: &mut Context<'_, Self>,
    ) {
        self.scroll.scroll_to(gpui::ListOffset {
            item_ix: block.index(),
            offset_in_item: px(0.0),
        });
        self.schedule_block_window(block.index(), cx);
        self.persist_state();
    }

    /// 程序化滚动不触发列表滚动回调，必须显式调度目标窗口。
    fn schedule_block_window(&mut self, start: usize, cx: &mut Context<'_, Self>) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let count = document.blocks().len();
        if count == 0 {
            return;
        }
        let start = start.min(count - 1);
        let end = start.saturating_add(32).min(count);
        self.schedule_blocks(start..end, cx);
    }

    fn schedule_from_scroll_top(&mut self, cx: &mut Context<'_, Self>) {
        let count = self
            .document
            .as_ref()
            .map_or(0, |document| document.blocks().len());
        let top = self.scroll.logical_scroll_top().item_ix;
        // End 滚动落点 item_ix == count；必须映射到底部实际可见窗口，
        // 否则只会调度末尾 overscan 块，底部其余可见块停在空白占位。
        let start = if count > 0 && top >= count {
            count.saturating_sub(32)
        } else {
            top
        };
        self.schedule_block_window(start, cx);
    }

    /// 键盘滚动只在渲染态生效；源码态交给内嵌编辑器。
    fn scroll_keyboard(&mut self, command: KeyboardScroll, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            cx.propagate();
            return;
        }
        let viewport = f32::from(self.scroll.viewport_bounds().size.height);
        let line = 56.0 * (self.zoom as f32 / 1_000.0) * crate::app_shell::ui_scale::ui_scale();
        let page = (viewport - line).max(line);
        match command {
            KeyboardScroll::LineUp => self.scroll.scroll_by(px(-line)),
            KeyboardScroll::LineDown => self.scroll.scroll_by(px(line)),
            KeyboardScroll::PageUp => self.scroll.scroll_by(px(-page)),
            KeyboardScroll::PageDown => self.scroll.scroll_by(px(page)),
            KeyboardScroll::Top => self.scroll.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            }),
            KeyboardScroll::Bottom => self.scroll.scroll_to_end(),
        }
        self.schedule_from_scroll_top(cx);
        self.persist_state();
        cx.notify();
    }

    /// 在渲染态按文档顺序移动链接焦点，并把目标块带入视口。
    fn move_link_focus(&mut self, forward: bool, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            cx.propagate();
            return;
        }
        let next = self.document.as_ref().and_then(|document| {
            let links = document.links();
            if links.is_empty() {
                return None;
            }
            let current = self
                .focused_link
                .as_ref()
                .and_then(|focused| links.iter().position(|link| link == focused));
            let index = match current {
                Some(index) if forward => (index + 1) % links.len(),
                Some(index) => (index + links.len() - 1) % links.len(),
                None if forward => 0,
                None => links.len() - 1,
            };
            Some(links[index].clone())
        });
        let Some(link) = next else {
            self.focused_link = None;
            cx.notify();
            return;
        };
        self.focused_link = Some(link.clone());
        self.scroll_to_block(link.block(), cx);
        self.persist_state();
        cx.notify();
    }

    fn open_focused_link(&mut self, cx: &mut Context<'_, Self>) {
        if self.effective_mode() != MarkdownRenderDecision::Progressive {
            cx.propagate();
            return;
        }
        let Some(link) = self.focused_link.clone() else {
            cx.propagate();
            return;
        };
        cx.emit(MarkdownViewEvent::OpenLink(link));
    }

    fn clear_link_focus(&mut self, cx: &mut Context<'_, Self>) {
        if self.focused_link.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    pub(crate) fn scroll_to_anchor(
        &mut self,
        target: Option<slterm_document::BlockId>,
        revision: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.revision != revision {
            return;
        }
        self.pending_fragment = None;
        if let Some(block) = target {
            self.scroll_to_block(block, cx);
        } else {
            self.scroll.scroll_to(gpui::ListOffset {
                item_ix: 0,
                offset_in_item: px(0.0),
            });
            self.schedule_from_scroll_top(cx);
            self.persist_state();
        }
    }

    pub(crate) fn scroll_to_fragment(
        &mut self,
        fragment: &str,
        revision: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if self.revision != revision {
            return;
        }
        if self.document_revision == Some(revision) {
            if let Some(block) = self
                .document
                .as_ref()
                .and_then(|document| document.resolve_anchor(fragment))
            {
                self.scroll_to_block(block, cx);
            }
        } else {
            self.pending_fragment = Some((revision, fragment.to_owned()));
        }
    }

    pub(crate) fn renew_view_lease(&mut self, cx: &mut App) {
        self.view_states.renew(&mut self.view_lease);
        self.source
            .update(cx, |source, _| source.share_lease(self.view_lease.clone()));
    }

    fn persist_state(&self) {
        let top = self.scroll.logical_scroll_top();
        let reading = self.document.as_deref().map(|document| {
            MarkdownReadingPosition::capture(
                top.item_ix,
                f32::from(top.offset_in_item).max(0.0).round() as u32,
                document,
            )
        });
        let mut state = MarkdownViewState::new(self.mode)
            .with_outline(self.outline)
            .with_zoom(self.zoom)
            .with_reading(
                self.view_states
                    .markdown_state(&self.view_key)
                    .reading()
                    .clone(),
            );
        if let Some(reading) = reading {
            state = state.with_reading(reading);
        }
        self.view_states
            .checkpoint_markdown(&self.view_lease, state);
    }

    fn toggle_mode(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.mode = match self.mode {
            MarkdownMode::Source => MarkdownMode::Render,
            MarkdownMode::Render => MarkdownMode::Source,
        };
        match self.mode {
            MarkdownMode::Source => {
                self.search = None;
                self.parse_task = None;
                self.parse_debounce = None;
                self.parse_in_flight = None;
                self.render_task = None;
                self.image_tasks.clear();
                self.formula_tasks.clear();
                self.images.clear();
                self.image_blocks.clear();
                self.image_failures.clear();
                self.formula_images.clear();
                self.formula_blocks.clear();
                self.formula_failures.clear();
                self.formula_attempts.clear();
                self.renderer.cancel();
                let focus = self.source.read(cx).focus_handle(cx);
                focus.focus(window, cx);
            }
            MarkdownMode::Render => {
                self.schedule_parse(cx);
                self.focus.focus(window, cx);
            }
        }
        self.persist_state();
        cx.notify();
    }

    pub(crate) fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn toggle_mode_for_test(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.toggle_mode(window, cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn source_for_test(&self) -> Entity<DocumentTextView> {
        self.source.clone()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn input_text_for_test(&self, cx: &App) -> String {
        self.source.read(cx).input_text_for_test()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_reading_for_test(&mut self, block: usize, offset: u32) {
        self.scroll.scroll_to(gpui::ListOffset {
            item_ix: block,
            offset_in_item: px(offset as f32),
        });
        self.persist_state();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn display_state_for_test(&self) -> (MarkdownMode, bool, u16) {
        (self.mode, self.outline, self.zoom)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn toggle_outline_for_test(&mut self, cx: &mut Context<'_, Self>) {
        self.toggle_outline(cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn zoom_in_for_test(&mut self, cx: &mut Context<'_, Self>) {
        self.zoom_in(cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_zoom_for_test(&mut self, zoom: u16, cx: &mut Context<'_, Self>) {
        self.set_zoom(zoom, cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn rendered_text_for_test(&self) -> String {
        self.document
            .as_deref()
            .map(|document| document.visible_text().to_owned())
            .unwrap_or_default()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn rendered_revision_for_test(&self) -> u64 {
        self.revision
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn parse_start_count_for_test(&self) -> u64 {
        self.parse_starts
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn set_parse_failure_for_test(&mut self, fail: bool, cx: &mut Context<'_, Self>) {
        self.parse_failure_for_test = fail;
        self.parse_failed = false;
        self.schedule_parse(cx);
        cx.notify();
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn schedule_shared_edit_parse_for_test(&mut self, cx: &mut Context<'_, Self>) {
        self.schedule_shared_edit_parse(cx);
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn theme_revision_for_test(&self) -> u64 {
        self.theme_revision
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn formula_cache_key_for_test(
        &self,
        source: &str,
        display: bool,
        font_size: f32,
        scale_factor: f32,
        color: [u8; 3],
    ) -> [u8; 32] {
        super::formula::FormulaRequest::new(
            source,
            display,
            font_size,
            scale_factor,
            self.zoom as f32 / 1_000.0,
            self.theme_revision,
            color,
        )
        .key()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn image_loaded_for_test(&self, url: &str) -> bool {
        self.images.contains_key(url)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn image_failed_for_test(&self, url: &str) -> bool {
        self.image_failures.contains(url)
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn reading_top_for_test(&self) -> (usize, u32) {
        let top = self.scroll.logical_scroll_top();
        (
            top.item_ix,
            f32::from(top.offset_in_item).max(0.0).round() as u32,
        )
    }
}

impl Focusable for MarkdownView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        MarkdownView::focus_handle(self, cx)
    }
}

impl Render for MarkdownView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) -> impl IntoElement {
        // 全局缩放变化会改变公式排版字号与光栅倍率；旧位图按缩放档累积没有意义。
        let scale_bits = crate::app_shell::ui_scale::ui_scale_bits();
        if self.formula_scale_bits != scale_bits {
            self.formula_scale_bits = scale_bits;
            self.formula_tasks.clear();
            self.formula_images.clear();
            self.formula_blocks.clear();
            self.formula_failures.clear();
            self.formula_attempts.clear();
        }
        let theme = cx.theme();
        let formula_color = cx
            .try_global::<crate::app_shell::config::Settings>()
            .map_or([0, 0, 0], |settings| settings.editor_theme.foreground);
        let fingerprint = MarkdownThemeFingerprint {
            foreground: theme.foreground,
            muted_foreground: theme.muted_foreground,
            link: theme.link,
            selection: theme.selection,
            border: theme.border,
            muted: theme.muted,
            background: theme.background,
            mono_font_family: theme.mono_font_family.clone(),
            formula_color,
        };
        if self.theme_fingerprint.as_ref() != Some(&fingerprint) {
            self.theme_fingerprint = Some(fingerprint);
            self.theme_revision = self
                .theme_revision
                .checked_add(1)
                .expect("Markdown 主题 revision 不得耗尽");
            self.formula_tasks.clear();
            self.formula_images.clear();
            self.formula_blocks.clear();
            self.formula_failures.clear();
            self.formula_attempts.clear();
        }
        self.sync_resource_authorization(cx);
        render::render_markdown(self, window, cx)
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests;
