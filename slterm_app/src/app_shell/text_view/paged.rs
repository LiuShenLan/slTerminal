use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::{SyncSender, sync_channel};

use gpui::{
    App, ContentMask, Context, Entity, FocusHandle, Focusable, Font, InteractiveElement as _,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render,
    ScrollWheelEvent, StatefulInteractiveElement as _, Styled as _, Task, Window, canvas, div, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{
    Copy, MoveDown, MoveLeft, MovePageDown, MovePageUp, MoveRight, MoveToEnd, MoveToEndOfLine,
    MoveToNextWord, MoveToPreviousWord, MoveToStart, MoveToStartOfLine, MoveUp, SelectAll,
    SelectToEnd, SelectToEndOfLine, SelectToNextWordEnd, SelectToPreviousWordStart, SelectToStart,
    SelectToStartOfLine,
};
use slterm_document::{
    DocumentId, DocumentPageCache, DocumentSession, DocumentTextRequest, LanguageId, PageKey,
    PagedSource, TextStateId,
};
use slterm_workspace::ViewKey;
use unicode_segmentation::UnicodeSegmentation;

use super::layout::{LayoutCache, LayoutMetrics, ThemeFingerprint};
use super::metrics::DisplayMap;
use super::pane::{self, PaintedRow};
use super::source::{PagedTextSource, TextSelection, VisibleLine, VisibleRow};
use super::view_state::{EditorViewState, EditorViewStateLease, EditorViewStateStore};
use super::{SelectDown, SelectLeft, SelectPageDown, SelectPageUp, SelectRight, SelectUp};
use crate::app_shell::config::Settings;
use crate::app_shell::paged_document::{BoundPageReader, PagedReaderChunks, paged_source_matches};
use crate::i18n::Message;

#[derive(Clone, Copy)]
struct PagedCursor {
    byte: usize,
    line: usize,
    column: Option<usize>,
}

impl PagedCursor {
    const fn new(byte: usize, line: usize, column: Option<usize>) -> Self {
        Self { byte, line, column }
    }
}

#[derive(Clone, Copy)]
enum PagedMotion {
    Horizontal { left: bool, select: bool },
    Vertical { down: bool, select: bool },
    Page { down: bool, select: bool },
    Word { left: bool, select: bool },
    DocumentBoundary { end: bool, select: bool },
    LineBoundary { end: bool, select: bool },
}

struct PagedMotionOutcome {
    cursor: PagedCursor,
    preferred_column: Option<usize>,
}

impl PagedMotionOutcome {
    const fn cursor(cursor: PagedCursor) -> Self {
        Self {
            cursor,
            preferred_column: None,
        }
    }

    const fn column(cursor: PagedCursor, preferred: usize) -> Self {
        Self {
            cursor,
            preferred_column: Some(preferred),
        }
    }
}

impl PagedMotion {
    const fn horizontal(left: bool, select: bool) -> Self {
        Self::Horizontal { left, select }
    }

    const fn vertical(down: bool, select: bool) -> Self {
        Self::Vertical { down, select }
    }

    const fn page(down: bool, select: bool) -> Self {
        Self::Page { down, select }
    }

    const fn word(left: bool, select: bool) -> Self {
        Self::Word { left, select }
    }

    const fn document_boundary(end: bool, select: bool) -> Self {
        Self::DocumentBoundary { end, select }
    }

    const fn line_boundary(end: bool, select: bool) -> Self {
        Self::LineBoundary { end, select }
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
type PaintedLines = Rc<RefCell<Vec<(usize, Option<String>)>>>;

/// 只读分页文本视图；正文只来自真实 PagedSource 与共享页缓存。
pub(crate) struct PagedTextView {
    document_id: DocumentId,
    view_lease: Option<EditorViewStateLease>,
    view_states: Option<EditorViewStateStore>,
    view_state_dirty: bool,
    language_override: Option<LanguageId>,
    wrap: bool,
    source: PagedSource,
    text_state: TextStateId,
    request: DocumentTextRequest,
    selection: TextSelection,
    anchor_line: usize,
    head_line: usize,
    anchor_column: Option<usize>,
    head_column: Option<usize>,
    preferred_column: Option<usize>,
    pending_motion: Option<PagedMotion>,
    mouse_anchor: Option<usize>,
    focus: FocusHandle,
    copy_generation: u64,
    copy_cancel: Option<SyncSender<()>>,
    copy_task: Option<Task<()>>,
    cache: Rc<RefCell<DocumentPageCache>>,
    reader: BoundPageReader,
    pending_pages: BTreeSet<usize>,
    failed_pages: BTreeSet<usize>,
    tasks: BTreeMap<usize, Task<()>>,
    closed: bool,
    scroll_line: usize,
    scroll_column: usize,
    wheel_remainder: f32,
    layout: Rc<RefCell<Option<LayoutMetrics>>>,
    layout_cache: Rc<RefCell<LayoutCache>>,
    theme_revision: u64,
    theme_fingerprint: Option<ThemeFingerprint>,
    #[cfg(all(test, feature = "gpui-test-support"))]
    painted_lines: PaintedLines,
    #[cfg(all(test, feature = "gpui-test-support"))]
    painted_selection_quads: Rc<RefCell<usize>>,
}

struct PagedPaintFrame {
    metrics: LayoutMetrics,
    selection: Range<usize>,
    rows: Vec<PaintedRow>,
}

struct PagedTextViewConfig {
    source: PagedSource,
    document_id: DocumentId,
    text_state: TextStateId,
    cache: Rc<RefCell<DocumentPageCache>>,
    reader: BoundPageReader,
    request: DocumentTextRequest,
    view_state: Option<(ViewKey, EditorViewStateStore)>,
}

/// 构造与重载共用：请求与 reader 必须绑定同一分页源代次。
fn validate_source_binding(
    document_id: DocumentId,
    source: &PagedSource,
    request: &DocumentTextRequest,
    reader: &BoundPageReader,
) {
    assert_eq!(request.document_id(), document_id);
    assert_eq!(
        request.source_generation(),
        Some(source.source_generation())
    );
    assert!(
        request
            .paged()
            .is_some_and(|requested| paged_source_matches(requested, source)),
        "PagedTextView 请求必须来自同一分页源"
    );
    assert!(
        reader.matches_source(source),
        "PagedTextView reader 必须绑定同一分页源"
    );
}

impl PagedTextView {
    pub(crate) fn new(
        session: &DocumentSession,
        cache: Rc<RefCell<DocumentPageCache>>,
        reader: BoundPageReader,
        request: DocumentTextRequest,
        view_key: ViewKey,
        view_states: EditorViewStateStore,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::from_parts(
            PagedTextViewConfig {
                source: session
                    .paged()
                    .expect("PagedTextView 只接受分页正文")
                    .clone(),
                document_id: session.id(),
                text_state: session.current_state(),
                cache,
                reader,
                request,
                view_state: Some((view_key, view_states)),
            },
            cx,
        )
    }

    /// 固定只读分页快照不注册 Document，也不恢复 Editor 阅读位置。
    pub(crate) fn fixed(
        source: PagedSource,
        document_id: DocumentId,
        text_state: TextStateId,
        cache: Rc<RefCell<DocumentPageCache>>,
        reader: BoundPageReader,
        request: DocumentTextRequest,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        Self::from_parts(
            PagedTextViewConfig {
                source,
                document_id,
                text_state,
                cache,
                reader,
                request,
                view_state: None,
            },
            cx,
        )
    }

    fn from_parts(config: PagedTextViewConfig, cx: &mut Context<'_, Self>) -> Self {
        let PagedTextViewConfig {
            source,
            document_id,
            text_state,
            cache,
            reader,
            request,
            view_state,
        } = config;
        validate_source_binding(document_id, &source, &request, &reader);
        let restored = view_state
            .as_ref()
            .map(|(key, states)| states.state(key))
            .unwrap_or_default();
        let (view_lease, view_states) = view_state.map_or((None, None), |(key, states)| {
            let lease = states.lease(&key);
            (Some(lease), Some(states))
        });
        // Paged 没有全文换行索引；显示行记录无法换算，退回顶部。
        let (scroll_line, scroll_column) = super::view_state::restored_scroll_position(
            &restored,
            source.line_index().line_count().saturating_sub(1),
            source.line_index().total_utf8_bytes(),
        );
        Self {
            document_id,
            view_lease,
            view_states,
            view_state_dirty: false,
            language_override: restored.language_override(),
            wrap: restored.wrap(),
            source,
            text_state,
            request,
            selection: TextSelection { anchor: 0, head: 0 },
            anchor_line: 0,
            head_line: 0,
            anchor_column: Some(0),
            head_column: Some(0),
            preferred_column: None,
            pending_motion: None,
            mouse_anchor: None,
            focus: cx.focus_handle().tab_stop(true),
            copy_generation: 0,
            copy_cancel: None,
            copy_task: None,
            cache,
            reader,
            pending_pages: BTreeSet::new(),
            failed_pages: BTreeSet::new(),
            tasks: BTreeMap::new(),
            closed: false,
            scroll_line,
            scroll_column,
            wheel_remainder: 0.0,
            layout: Rc::default(),
            layout_cache: Rc::default(),
            theme_revision: 0,
            theme_fingerprint: None,
            #[cfg(all(test, feature = "gpui-test-support"))]
            painted_lines: Rc::default(),
            #[cfg(all(test, feature = "gpui-test-support"))]
            painted_selection_quads: Rc::default(),
        }
    }

    pub(crate) fn renew_view_lease(&mut self) {
        if self.closed {
            return;
        }
        super::view_state::renew_lease(&self.view_states, &mut self.view_lease);
    }

    pub(crate) fn view_state_access(&self) -> Option<(EditorViewStateStore, EditorViewStateLease)> {
        super::view_state::shared_access(&self.view_states, &self.view_lease)
    }

    pub(crate) fn share_lease(&mut self, lease: EditorViewStateLease) {
        if self.view_states.is_some() {
            self.view_lease = Some(lease);
        }
    }

    pub(crate) fn share_focus(&mut self, focus: FocusHandle) {
        if !self.closed {
            self.focus = focus;
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn scroll_state_for_test(&self) -> (usize, usize, Range<usize>, bool) {
        (
            self.scroll_line,
            self.scroll_column,
            self.selection.range(),
            self.pending_motion.is_some(),
        )
    }

    pub(crate) fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        self.tasks.clear();
        self.pending_pages.clear();
        self.pending_motion = None;
        self.mouse_anchor = None;
        self.view_state_dirty = false;
        self.view_lease = None;
        self.invalidate_copy();
    }

    pub(crate) fn relocate_reader(&mut self, reader: BoundPageReader, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        assert!(
            reader.matches_source(&self.source),
            "PagedTextView 更换 reader 必须绑定当前分页源"
        );
        self.reader = reader;
        self.tasks.clear();
        self.pending_pages.clear();
        self.failed_pages.clear();
        self.try_pending_motion(cx);
        cx.notify();
    }

    pub(crate) fn apply_snapshot(
        &mut self,
        session: &DocumentSession,
        request: DocumentTextRequest,
        reader: BoundPageReader,
        cx: &mut Context<'_, Self>,
    ) {
        if self.closed {
            return;
        }
        let source = session
            .paged()
            .expect("PagedTextView 只接受分页正文")
            .clone();
        validate_source_binding(session.id(), &source, &request, &reader);
        self.source = source;
        self.text_state = session.current_state();
        self.request = request;
        self.reader = reader;
        self.tasks.clear();
        self.pending_pages.clear();
        self.failed_pages.clear();
        self.pending_motion = None;
        self.mouse_anchor = None;
        self.selection = TextSelection { anchor: 0, head: 0 };
        self.anchor_line = 0;
        self.head_line = 0;
        self.anchor_column = Some(0);
        self.head_column = Some(0);
        self.preferred_column = None;
        self.scroll_line = self
            .scroll_line
            .min(self.source.line_index().line_count().saturating_sub(1));
        self.scroll_column = 0;
        self.wheel_remainder = 0.0;
        self.layout = Rc::default();
        self.layout_cache = Rc::default();
        self.invalidate_copy();
        cx.notify();
    }

    /// 旧代次回执不得结算或污染当前源；失败页在当前视图内不自动重试。
    fn apply_page_result(
        &mut self,
        page: usize,
        generation: u64,
        fingerprint: [u8; 32],
        result: io::Result<String>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.closed
            || generation != self.source.source_generation()
            || fingerprint != *self.source.fingerprint()
        {
            return;
        }
        self.pending_pages.remove(&page);
        match result {
            Ok(text) => {
                let key = PageKey::new(self.document_id, generation, page);
                if !self.cache.borrow_mut().insert(key, text) {
                    self.failed_pages.insert(page);
                }
            }
            Err(_) => {
                self.failed_pages.insert(page);
            }
        }
        self.try_pending_motion(cx);
        cx.notify();
    }

    fn select_all(&mut self, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        self.pending_motion = None;
        self.selection = TextSelection {
            anchor: 0,
            head: self.source.line_index().total_utf8_bytes(),
        };
        self.anchor_line = 0;
        self.head_line = self.source.line_index().line_count().saturating_sub(1);
        self.anchor_column = Some(0);
        self.head_column = None;
        self.preferred_column = None;
        cx.notify();
    }

    fn invalidate_copy(&mut self) -> u64 {
        self.copy_generation = self
            .copy_generation
            .checked_add(1)
            .expect("复制代次不得耗尽");
        if let Some(cancel) = self.copy_cancel.take() {
            let _ = cancel.try_send(());
        }
        self.copy_task = None;
        self.copy_generation
    }

    fn apply_copy_result(
        &mut self,
        generation: u64,
        result: Result<String, slterm_document::SearchError>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.closed || generation != self.copy_generation {
            return;
        }
        self.copy_cancel = None;
        if let Ok(text) = result {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        }
    }

    fn copy(&mut self, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        let generation = self.invalidate_copy();
        let range = self.selection.range();
        if range.is_empty() {
            return;
        }
        let request = self.request.clone();
        let reader = self.reader.clone();
        let source = request.paged().expect("复制请求必须为 Paged").clone();
        let (cancel, cancellation) = sync_channel(1);
        self.copy_cancel = Some(cancel);
        let background = cx.background_executor().spawn(async move {
            match PagedReaderChunks::new(&source, reader) {
                Ok(chunks) => request.copy_range(range, chunks, &cancellation),
                Err(error) => Err(error),
            }
        });
        let target = cx.entity().downgrade();
        self.copy_task = Some(cx.spawn(async move |_, cx| {
            let result = background.await;
            let Some(target) = target.upgrade() else {
                return;
            };
            target.update(cx, |view, cx| {
                view.apply_copy_result(generation, result, cx);
            });
        }));
    }

    fn selection_cursor(&self, anchor: bool) -> PagedCursor {
        if anchor {
            PagedCursor::new(self.selection.anchor, self.anchor_line, self.anchor_column)
        } else {
            PagedCursor::new(self.selection.head, self.head_line, self.head_column)
        }
    }

    fn compute_motion(
        &self,
        source: &mut PagedTextSource<'_>,
        motion: PagedMotion,
    ) -> Option<PagedMotionOutcome> {
        match motion {
            PagedMotion::Horizontal { left, select } => {
                let range = self.selection.range();
                if !select && !range.is_empty() {
                    let anchor = if left {
                        self.selection.anchor <= self.selection.head
                    } else {
                        self.selection.anchor >= self.selection.head
                    };
                    let mut cursor = self.selection_cursor(anchor);
                    if cursor.column.is_none() {
                        cursor.column = Some(source.column_at(cursor.line, cursor.byte)?);
                    }
                    return Some(PagedMotionOutcome::cursor(cursor));
                }
                let byte = if left {
                    source.previous_grapheme_boundary(self.selection.head)
                } else {
                    source.next_grapheme_boundary(self.selection.head)
                };
                let Some(byte) = byte else {
                    let at_boundary = if left {
                        self.selection.head == 0
                    } else {
                        self.selection.head == self.source.line_index().total_utf8_bytes()
                    };
                    if !at_boundary {
                        return None;
                    }
                    return Some(PagedMotionOutcome::cursor(self.selection_cursor(false)));
                };
                let current = source.line_byte_range(self.head_line)?;
                let line = if byte < current.start {
                    self.head_line.checked_sub(1)?
                } else if byte > current.end {
                    (self.head_line + 1).min(self.source.line_index().line_count() - 1)
                } else {
                    self.head_line
                };
                let column = source.column_at(line, byte)?;
                Some(PagedMotionOutcome::cursor(PagedCursor::new(
                    byte,
                    line,
                    Some(column),
                )))
            }
            PagedMotion::Vertical { down, .. } => {
                let last = self.source.line_index().line_count().saturating_sub(1);
                let target = if down {
                    (self.head_line + 1).min(last)
                } else {
                    self.head_line.saturating_sub(1)
                };
                self.vertical_column_motion(source, target)
            }
            PagedMotion::Page { down, .. } => {
                let rows = self.visible_rows();
                let last = self.source.line_index().line_count().saturating_sub(1);
                let target = if down {
                    self.head_line.saturating_add(rows).min(last)
                } else {
                    self.head_line.saturating_sub(rows)
                };
                self.vertical_column_motion(source, target)
            }
            PagedMotion::Word { left, .. } => {
                let (line, byte) = self.word_target(source, left)?;
                let column = source.column_at(line, byte);
                Some(PagedMotionOutcome::cursor(PagedCursor::new(
                    byte, line, column,
                )))
            }
            PagedMotion::DocumentBoundary { end, .. } => {
                let last = self.source.line_index().line_count().saturating_sub(1);
                let cursor = if end {
                    let range = source.line_byte_range(last)?;
                    PagedCursor::new(range.end, last, source.column_at(last, range.end))
                } else {
                    PagedCursor::new(0, 0, Some(0))
                };
                Some(PagedMotionOutcome::cursor(cursor))
            }
            PagedMotion::LineBoundary { end, .. } => {
                let range = source.line_byte_range(self.head_line)?;
                let byte = if end { range.end } else { range.start };
                let column = if end {
                    source.column_at(self.head_line, byte)?
                } else {
                    0
                };
                Some(PagedMotionOutcome::cursor(PagedCursor::new(
                    byte,
                    self.head_line,
                    Some(column),
                )))
            }
        }
    }

    fn visible_rows(&self) -> usize {
        self.layout
            .borrow()
            .map_or(20, |metrics| metrics.visible_rows())
            .max(1)
    }

    /// 纵向或翻页落到目标行：保留目标显示列，列缺失且无法从缓存换算时放弃。
    fn vertical_column_motion(
        &self,
        source: &mut PagedTextSource<'_>,
        target: usize,
    ) -> Option<PagedMotionOutcome> {
        if target == self.head_line {
            return None;
        }
        let current_column = match self.head_column {
            Some(column) => Some(column),
            None => source.column_at(self.head_line, self.selection.head),
        };
        let preferred = match (self.preferred_column, current_column) {
            (Some(column), _) => column,
            (None, Some(column)) => column,
            (None, None) => return None,
        };
        let (byte, column) = source.byte_at_column(target, preferred)?;
        Some(PagedMotionOutcome::column(
            PagedCursor::new(byte, target, Some(column)),
            preferred,
        ))
    }

    fn full_line(source: &mut PagedTextSource<'_>, line: usize) -> Option<VisibleLine> {
        match source
            .visible_line_windows(line..line + 1, 0..usize::MAX)
            .into_iter()
            .next()?
        {
            VisibleRow::Text(line) => Some(line),
            VisibleRow::Loading { .. } => None,
        }
    }

    fn is_word_char(ch: char) -> bool {
        ch.is_alphanumeric() || ch == '_'
    }

    /// 局部偏移夹紧到最近的完整字素起点；非法字节位置不得进入切片。
    fn floor_grapheme_boundary(text: &str, index: usize) -> usize {
        let index = index.min(text.len());
        if index >= text.len() {
            return text.len();
        }
        text.grapheme_indices(true)
            .take_while(|(start, _)| *start <= index)
            .last()
            .map_or(0, |(start, _)| start)
    }

    fn grapheme_is_word(grapheme: &str) -> bool {
        grapheme.chars().any(Self::is_word_char)
    }

    /// 按词移动：逐行物化当前行，跨行时落到上一行末尾或下一行开头。
    fn word_target(&self, source: &mut PagedTextSource<'_>, left: bool) -> Option<(usize, usize)> {
        let last_line = self.source.line_index().line_count().saturating_sub(1);
        let total = self.source.line_index().total_utf8_bytes();
        let mut line = self.head_line.min(last_line);
        let mut pos = self.selection.head.min(total);
        if left {
            loop {
                let view = Self::full_line(source, line)?;
                let start = view.byte_range().start;
                let text = view.text();
                let local = Self::floor_grapheme_boundary(text, pos.saturating_sub(start));
                let mut word_start = None;
                let mut in_word = false;
                for (index, grapheme) in text[..local].grapheme_indices(true).rev() {
                    if Self::grapheme_is_word(grapheme) {
                        word_start = Some(index);
                        in_word = true;
                    } else if in_word {
                        break;
                    }
                }
                if let Some(index) = word_start {
                    return Some((line, start + index));
                }
                if pos > start {
                    return Some((line, start));
                }
                if line == 0 {
                    return Some((0, 0));
                }
                let previous = line - 1;
                let view = Self::full_line(source, previous)?;
                line = previous;
                pos = view.byte_range().end;
            }
        } else {
            loop {
                let view = Self::full_line(source, line)?;
                let start = view.byte_range().start;
                let text = view.text();
                let local = Self::floor_grapheme_boundary(text, pos.saturating_sub(start));
                let mut in_word = false;
                for (index, grapheme) in text[local..].grapheme_indices(true) {
                    if Self::grapheme_is_word(grapheme) {
                        in_word = true;
                    } else if in_word {
                        return Some((line, start + local + index));
                    }
                }
                if in_word {
                    return Some((line, start + text.len()));
                }
                if line >= last_line {
                    return None;
                }
                line += 1;
                pos = view.byte_range().end.saturating_add(1).min(total);
            }
        }
    }

    fn start_motion(&mut self, motion: PagedMotion, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        self.pending_motion = Some(motion);
        self.try_pending_motion(cx);
    }

    fn try_pending_motion(&mut self, cx: &mut Context<'_, Self>) {
        let Some(motion) = self.pending_motion else {
            return;
        };
        let source = self.source.clone();
        let cache = self.cache.clone();
        let (outcome, missing) = {
            let mut cache = cache.borrow_mut();
            let mut text =
                PagedTextSource::new(self.document_id, &source, &mut cache, DisplayMap::new(4));
            let outcome = self.compute_motion(&mut text, motion);
            (
                outcome,
                text.missing_pages().iter().copied().collect::<Vec<_>>(),
            )
        };
        if let Some(outcome) = outcome {
            self.pending_motion = None;
            self.move_to(
                outcome.cursor,
                match motion {
                    PagedMotion::Horizontal { select, .. }
                    | PagedMotion::Vertical { select, .. }
                    | PagedMotion::Page { select, .. }
                    | PagedMotion::Word { select, .. }
                    | PagedMotion::DocumentBoundary { select, .. }
                    | PagedMotion::LineBoundary { select, .. } => select,
                },
                outcome.preferred_column,
                cx,
            );
        } else if missing.is_empty() {
            self.pending_motion = None;
        } else {
            let requests = self.claim_pages(&missing);
            if !missing.iter().any(|page| self.pending_pages.contains(page)) {
                self.pending_motion = None;
                return;
            }
            let tasks = Self::spawn_page_requests(&cx.entity(), requests, cx);
            self.tasks.extend(tasks);
        }
    }

    fn move_to(
        &mut self,
        cursor: PagedCursor,
        select: bool,
        preferred_column: Option<usize>,
        cx: &mut Context<'_, Self>,
    ) {
        if select {
            self.selection.head = cursor.byte;
            self.head_line = cursor.line;
            self.head_column = cursor.column;
        } else {
            self.selection = TextSelection {
                anchor: cursor.byte,
                head: cursor.byte,
            };
            self.anchor_line = cursor.line;
            self.head_line = cursor.line;
            self.anchor_column = cursor.column;
            self.head_column = cursor.column;
        }
        self.preferred_column = preferred_column;
        self.ensure_cursor_visible();
        cx.notify();
    }

    fn persist_view_state(&mut self) {
        let next = EditorViewState::reading(
            self.scroll_line,
            self.scroll_column,
            self.wrap,
            self.language_override,
        );
        if super::view_state::checkpoint_reading(&self.view_states, &self.view_lease, next)
            .is_some()
        {
            self.view_state_dirty = true;
        }
    }

    fn ensure_cursor_visible(&mut self) {
        if self.closed {
            return;
        }
        let previous = (self.scroll_line, self.scroll_column);
        let Some(metrics) = *self.layout.borrow() else {
            return;
        };
        pane::reveal_row(
            &mut self.scroll_line,
            self.head_line,
            metrics.visible_rows(),
        );
        let Some(column) = self.head_column else {
            if previous != (self.scroll_line, self.scroll_column) {
                self.persist_view_state();
            }
            return;
        };
        pane::reveal_column(
            &mut self.scroll_column,
            column,
            metrics.visible_whole_columns(),
        );
        if previous != (self.scroll_line, self.scroll_column) {
            self.persist_view_state();
        }
    }

    fn byte_for_point(&self, point: gpui::Point<Pixels>) -> Option<PagedCursor> {
        let metrics = (*self.layout.borrow())?;
        let x = (point.x - metrics.bounds.origin.x).max(px(0.0));
        let y = (point.y - metrics.bounds.origin.y).max(px(0.0));
        let row = self.scroll_line + pane::viewport_row_offset(y, metrics.line_height);
        let line_count = self.source.line_index().line_count();
        if row >= line_count {
            // 分页正文最后一行之下的空白：选区落到解码文本末尾，而非源字节长度。
            let byte = self.source.line_index().total_utf8_bytes();
            return Some(PagedCursor::new(byte, line_count.saturating_sub(1), None));
        }
        let map = DisplayMap::new(4);
        let mut cache = self.cache.borrow_mut();
        let mut source = PagedTextSource::new(self.document_id, &self.source, &mut cache, map);
        let row = source
            .visible_line_windows(
                row..row + 1,
                self.scroll_column..self.scroll_column.saturating_add(metrics.visible_columns()),
            )
            .into_iter()
            .next()?;
        let line = row.as_text()?;
        let viewport_column = pane::viewport_column(x, metrics.cell_width);
        let target_column = self.scroll_column.saturating_add(viewport_column);
        let local = map.byte_at_column_from(line.text(), target_column, line.display_start())?;
        let column = map.column_at_from(line.text(), local, line.display_start())?;
        Some(PagedCursor::new(
            line.byte_range().start + local,
            line.index(),
            Some(column),
        ))
    }

    fn mouse_down(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        if self.closed || event.button != MouseButton::Left {
            return;
        }
        let Some(position) = self.byte_for_point(event.position) else {
            return;
        };
        let anchor = if event.modifiers.shift {
            self.selection.anchor
        } else {
            position.byte
        };
        if !event.modifiers.shift {
            self.anchor_line = position.line;
            self.anchor_column = position.column;
        }
        self.pending_motion = None;
        self.mouse_anchor = Some(anchor);
        self.selection = TextSelection {
            anchor,
            head: position.byte,
        };
        self.head_line = position.line;
        self.head_column = position.column;
        self.preferred_column = None;
        window.focus(&self.focus, cx);
        self.ensure_cursor_visible();
        cx.notify();
        cx.stop_propagation();
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        let Some(anchor) = self.mouse_anchor else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.mouse_anchor = None;
            return;
        }
        let Some(position) = self.byte_for_point(event.position) else {
            return;
        };
        self.selection = TextSelection {
            anchor,
            head: position.byte,
        };
        self.head_line = position.line;
        self.head_column = position.column;
        self.preferred_column = None;
        self.ensure_cursor_visible();
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        if !self.closed && event.button == MouseButton::Left {
            self.mouse_anchor = None;
        }
    }

    fn scroll_wheel(&mut self, event: &ScrollWheelEvent, cx: &mut Context<'_, Self>) {
        if self.closed {
            return;
        }
        let Some(metrics) = *self.layout.borrow() else {
            return;
        };
        let pixels = event.delta.pixel_delta(metrics.line_height).y.as_f32();
        if !pixels.is_finite() {
            return;
        }
        let lines =
            pane::wheel_scroll_lines(&mut self.wheel_remainder, pixels, metrics.line_height);
        let previous = self.scroll_line;
        self.scroll_line = pane::scroll_rows_by(
            self.scroll_line,
            lines,
            self.source.line_index().line_count().saturating_sub(1),
        );
        if self.scroll_line != previous {
            self.persist_view_state();
        }
        if lines != 0 {
            cx.notify();
        }
    }

    fn claim_pages(&mut self, pages: &[usize]) -> Vec<(usize, u64, [u8; 32], BoundPageReader)> {
        if self.closed {
            return Vec::new();
        }
        let generation = self.source.source_generation();
        let fingerprint = *self.source.fingerprint();
        pages
            .iter()
            .copied()
            .filter(|page| {
                if self.source.index().page(*page).is_none()
                    || self.pending_pages.contains(page)
                    || self.failed_pages.contains(page)
                {
                    return false;
                }
                let key = PageKey::new(self.document_id, generation, *page);
                if self.cache.borrow_mut().get(&key).is_some() {
                    return false;
                }
                self.pending_pages.insert(*page);
                true
            })
            .map(|page| (page, generation, fingerprint, self.reader.clone()))
            .collect()
    }

    /// 用户显式重试：清空失败抑制并重新请求失败页；不做逐帧自动重试。
    pub(crate) fn retry_failed_pages(&mut self, cx: &mut Context<'_, Self>) {
        if self.closed || self.failed_pages.is_empty() {
            return;
        }
        let pages = std::mem::take(&mut self.failed_pages)
            .into_iter()
            .collect::<Vec<_>>();
        let requests = self.claim_pages(&pages);
        let tasks = Self::spawn_page_requests(&cx.entity(), requests, cx);
        self.tasks.extend(tasks);
        cx.notify();
    }

    /// 缺页读取由 foreground Task 持有；Drop 会级联取消等待中的后台读取。
    fn request_pages(view: &Entity<Self>, pages: Vec<usize>, cx: &mut App) {
        let requests = view.update(cx, |view, _| {
            view.tasks.retain(|_, task| !task.is_ready());
            view.claim_pages(&pages)
        });
        let tasks = Self::spawn_page_requests(view, requests, cx);
        view.update(cx, |view, _| view.tasks.extend(tasks));
    }

    fn spawn_page_requests(
        view: &Entity<Self>,
        requests: Vec<(usize, u64, [u8; 32], BoundPageReader)>,
        cx: &mut App,
    ) -> Vec<(usize, Task<()>)> {
        let mut tasks = Vec::with_capacity(requests.len());
        for (page, generation, fingerprint, reader) in requests {
            let background = cx
                .background_executor()
                .spawn(async move { reader.read_page(page) });
            let target = view.downgrade();
            let task = cx.spawn(async move |cx| {
                let result = background.await;
                let Some(target) = target.upgrade() else {
                    return;
                };
                target.update(cx, |view, cx| {
                    view.apply_page_result(page, generation, fingerprint, result, cx);
                });
            });
            tasks.push((page, task));
        }
        tasks
    }
}

impl Drop for PagedTextView {
    fn drop(&mut self) {
        self.close();
        if self.view_state_dirty {
            self.persist_view_state();
        }
    }
}

impl Focusable for PagedTextView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for PagedTextView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<'_, Self>) -> impl gpui::IntoElement {
        if self.closed {
            return div();
        }
        let theme = cx.theme();
        let foreground = theme.foreground;
        let selection_color = theme.selection;
        let background = theme.background;
        let banner_background = theme.muted;
        let banner_foreground = theme.warning_foreground;
        let language = cx
            .try_global::<Settings>()
            .map_or(crate::i18n::UiLanguage::EnUs, |settings| settings.language);
        let page_failed = language.text(Message::PagedPageFailed);
        let retry_label = language.text(Message::PagedRetry);
        pane::advance_theme_revision(
            theme,
            theme.mono_font_size,
            &mut self.theme_revision,
            &mut self.theme_fingerprint,
        );
        let font = Font {
            family: theme.mono_font_family.clone(),
            ..Font::default()
        };
        let view = cx.entity();
        let document_id = self.document_id;
        let source = self.source.clone();
        let cache = self.cache.clone();
        let layout_cache = self.layout_cache.clone();
        let layout = self.layout.clone();
        let theme_revision = self.theme_revision;
        let scroll_line = self.scroll_line;
        let scroll_column = self.scroll_column;
        let selection = self.selection.range();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let painted_lines = self.painted_lines.clone();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let painted_selection_quads = self.painted_selection_quads.clone();
        #[cfg(all(test, feature = "gpui-test-support"))]
        let painted_selection_quads_paint = self.painted_selection_quads.clone();
        let content = canvas(
            move |bounds, window, cx| {
                let font_size = px(crate::app_shell::text_view::effective_editor_font_size_px());
                let line_height = pane::line_height_for(font_size);
                let cell_width = pane::cell_width_for(window, &font, font_size, foreground);
                let metrics = LayoutMetrics {
                    bounds,
                    cell_width,
                    line_height,
                };
                *layout.borrow_mut() = Some(metrics);
                pane::activate_layout_cache(
                    &mut layout_cache.borrow_mut(),
                    document_id,
                    0,
                    &font,
                    font_size,
                    metrics,
                    bounds.size.width,
                    false,
                    scroll_column,
                    window.scale_factor(),
                    theme_revision,
                );
                let height: f32 = bounds.size.height.into();
                let count = (height / line_height.as_f32()).ceil().max(1.0) as usize;
                let columns = (bounds.size.width / cell_width).ceil().max(1.0) as usize;
                let (rows, missing) = {
                    let mut cache = cache.borrow_mut();
                    let mut text =
                        PagedTextSource::new(document_id, &source, &mut cache, DisplayMap::new(4));
                    let rows = text.visible_line_windows(
                        scroll_line..scroll_line + count,
                        scroll_column..scroll_column.saturating_add(columns),
                    );
                    let missing = text.missing_pages().iter().copied().collect::<Vec<_>>();
                    (rows, missing)
                };
                Self::request_pages(&view, missing, cx);
                #[cfg(all(test, feature = "gpui-test-support"))]
                {
                    *painted_selection_quads.borrow_mut() = 0;
                    *painted_lines.borrow_mut() = rows
                        .iter()
                        .map(|row| {
                            (
                                row.index(),
                                row.as_text().map(|line| line.text().to_owned()),
                            )
                        })
                        .collect();
                }
                let mut cache = layout_cache.borrow_mut();
                let rows = rows
                    .into_iter()
                    .enumerate()
                    .map(|(offset, row)| {
                        let line = match row {
                            VisibleRow::Text(line) => {
                                let run_len = line.text().len();
                                let (shaped, _) = pane::shape_line_cached(
                                    &mut cache,
                                    window,
                                    font_size,
                                    &line,
                                    Vec::new(),
                                    |_| vec![pane::text_run(run_len, &font, foreground)],
                                );
                                Some((shaped, line))
                            }
                            VisibleRow::Loading { .. } => None,
                        };
                        PaintedRow { row: offset, line }
                    })
                    .collect();
                PagedPaintFrame {
                    metrics,
                    selection,
                    rows,
                }
            },
            move |bounds, frame, window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let map = DisplayMap::new(4);
                    let mut count_selection = || {
                        #[cfg(all(test, feature = "gpui-test-support"))]
                        {
                            *painted_selection_quads_paint.borrow_mut() += 1;
                        }
                    };
                    pane::paint_selection(
                        &frame.rows,
                        &frame.selection,
                        frame.metrics,
                        scroll_column,
                        false,
                        &map,
                        selection_color,
                        window,
                        &mut count_selection,
                    );
                    pane::paint_text(&frame.rows, frame.metrics, scroll_column, false, window, cx);
                });
            },
        )
        .size_full()
        .overflow_hidden()
        .bg(background);
        let mut root = div()
            .relative()
            .size_full()
            .cursor(gpui::CursorStyle::IBeam)
            .child(content);
        if !self.failed_pages.is_empty() {
            let view = cx.entity();
            root = root.child(
                div()
                    .id("paged-page-retry")
                    .debug_selector(|| "paged-page-retry".to_string())
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .px_3()
                    .py_1()
                    .bg(banner_background)
                    .text_color(banner_foreground)
                    .text_sm()
                    .cursor_pointer()
                    .child(format!("{page_failed} {retry_label}"))
                    .on_click(move |_, _, cx| {
                        view.update(cx, |view, cx| view.retry_failed_pages(cx));
                    }),
            );
        }
        let root = bind_text_actions!(
            cx,
            root.key_context("DocumentText")
                .track_focus(&self.focus)
                .size_full();
            MoveLeft => |view, cx| view.start_motion(PagedMotion::horizontal(true, false), cx),
            MoveRight => |view, cx| view.start_motion(PagedMotion::horizontal(false, false), cx),
            MoveUp => |view, cx| view.start_motion(PagedMotion::vertical(false, false), cx),
            MoveDown => |view, cx| view.start_motion(PagedMotion::vertical(true, false), cx),
            SelectLeft => |view, cx| view.start_motion(PagedMotion::horizontal(true, true), cx),
            SelectRight => |view, cx| view.start_motion(PagedMotion::horizontal(false, true), cx),
            SelectUp => |view, cx| view.start_motion(PagedMotion::vertical(false, true), cx),
            SelectDown => |view, cx| view.start_motion(PagedMotion::vertical(true, true), cx),
            MoveToStartOfLine => |view, cx| view.start_motion(PagedMotion::line_boundary(false, false), cx),
            MoveToEndOfLine => |view, cx| view.start_motion(PagedMotion::line_boundary(true, false), cx),
            SelectToStartOfLine => |view, cx| view.start_motion(PagedMotion::line_boundary(false, true), cx),
            SelectToEndOfLine => |view, cx| view.start_motion(PagedMotion::line_boundary(true, true), cx),
            MovePageUp => |view, cx| view.start_motion(PagedMotion::page(false, false), cx),
            MovePageDown => |view, cx| view.start_motion(PagedMotion::page(true, false), cx),
            SelectPageUp => |view, cx| view.start_motion(PagedMotion::page(false, true), cx),
            SelectPageDown => |view, cx| view.start_motion(PagedMotion::page(true, true), cx),
            MoveToPreviousWord => |view, cx| view.start_motion(PagedMotion::word(true, false), cx),
            MoveToNextWord => |view, cx| view.start_motion(PagedMotion::word(false, false), cx),
            SelectToPreviousWordStart => |view, cx| view.start_motion(PagedMotion::word(true, true), cx),
            SelectToNextWordEnd => |view, cx| view.start_motion(PagedMotion::word(false, true), cx),
            MoveToStart => |view, cx| view.start_motion(PagedMotion::document_boundary(false, false), cx),
            MoveToEnd => |view, cx| view.start_motion(PagedMotion::document_boundary(true, false), cx),
            SelectToStart => |view, cx| view.start_motion(PagedMotion::document_boundary(false, true), cx),
            SelectToEnd => |view, cx| view.start_motion(PagedMotion::document_boundary(true, true), cx),
            SelectAll => |view, cx| view.select_all(cx),
            Copy => |view, cx| view.copy(cx),
        );
        root.on_mouse_down(
            MouseButton::Left,
            cx.listener(|view, event: &MouseDownEvent, window, cx| {
                view.mouse_down(event, window, cx);
            }),
        )
        .on_mouse_move(cx.listener(|view, event: &MouseMoveEvent, _, cx| {
            view.mouse_move(event, cx);
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|view, event: &MouseUpEvent, _, _| {
                view.mouse_up(event);
            }),
        )
        .on_scroll_wheel(cx.listener(|view, event: &ScrollWheelEvent, _, cx| {
            view.scroll_wheel(event, cx);
        }))
    }
}

#[cfg(all(test, feature = "gpui-test-support"))]
mod tests {
    include!("paged_tests.rs");
}
