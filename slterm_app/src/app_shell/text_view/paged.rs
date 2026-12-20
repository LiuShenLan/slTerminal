use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::ops::Range;
use std::rc::Rc;
use std::sync::mpsc::{SyncSender, sync_channel};

use gpui::{
    App, ContentMask, Context, Entity, FocusHandle, Focusable, Font, InteractiveElement as _,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ParentElement as _, Pixels, Render,
    ScrollWheelEvent, ShapedLine, StatefulInteractiveElement as _, Styled as _, Task, TextAlign,
    TextRun, Window, canvas, div, fill, point, px, size,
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

use super::layout::{
    FontMetricsKey, LayoutCache, LayoutMetrics, LineLayoutKey, TextLayoutKey, ThemeFingerprint,
};
use super::metrics::{DisplayMap, MAX_DISPLAY_COLUMNS_PER_BYTE};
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
    cell_width: Pixels,
    line_height: Pixels,
    selection: Range<usize>,
    rows: Vec<(usize, Option<(ShapedLine, VisibleLine)>)>,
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
        assert_eq!(request.document_id(), document_id);
        assert_eq!(
            request.source_generation(),
            Some(source.source_generation())
        );
        assert!(
            request
                .paged()
                .is_some_and(|requested| paged_source_matches(requested, &source)),
            "PagedTextView 请求必须来自同一分页源"
        );
        assert!(
            reader.matches_source(&source),
            "PagedTextView reader 必须绑定同一分页源"
        );
        let restored = view_state
            .as_ref()
            .map(|(key, states)| states.state(key))
            .unwrap_or_default();
        let (view_lease, view_states) = view_state.map_or((None, None), |(key, states)| {
            let lease = states.lease(&key);
            (Some(lease), Some(states))
        });
        let restored_line = match restored.scroll_unit() {
            super::view_state::ScrollUnit::LogicalLine => restored.scroll_line(),
            // Paged 没有全文换行索引；显示行记录无法换算，退回顶部。
            super::view_state::ScrollUnit::DisplayRow => 0,
        };
        let scroll_line = restored_line.min(source.line_index().line_count().saturating_sub(1));
        // 恢复列是首可见显示列；显示宽度不超过源 UTF-8 字节数的 4 倍，
        // 先按全文上界夹紧，避免 usize::MAX 之类的坏记录进入绘制与命中测试。
        let scroll_column = restored.scroll_column().min(
            source
                .line_index()
                .total_utf8_bytes()
                .saturating_mul(MAX_DISPLAY_COLUMNS_PER_BYTE),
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
        if let (Some(states), Some(lease)) = (&self.view_states, &mut self.view_lease) {
            states.renew(lease);
        }
    }

    pub(crate) fn view_state_access(&self) -> Option<(EditorViewStateStore, EditorViewStateLease)> {
        Some((self.view_states.clone()?, self.view_lease.clone()?))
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
    pub(crate) fn painted_lines_for_test(&self) -> Vec<(usize, Option<String>)> {
        self.painted_lines.borrow().clone()
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn painted_selection_quads_for_test(&self) -> usize {
        *self.painted_selection_quads.borrow()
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

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn is_closed_for_test(&self) -> bool {
        self.closed
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn view_state_dirty_for_test(&self) -> bool {
        self.view_state_dirty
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
        assert_eq!(request.document_id(), session.id());
        assert_eq!(
            request.source_generation(),
            Some(source.source_generation())
        );
        assert!(
            request
                .paged()
                .is_some_and(|requested| paged_source_matches(requested, &source)),
            "PagedTextView 快照请求必须来自同一分页源"
        );
        assert!(
            reader.matches_source(&source),
            "PagedTextView 快照 reader 必须绑定同一分页源"
        );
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
            PagedCursor {
                byte: self.selection.anchor,
                line: self.anchor_line,
                column: self.anchor_column,
            }
        } else {
            PagedCursor {
                byte: self.selection.head,
                line: self.head_line,
                column: self.head_column,
            }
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
                    return Some(PagedMotionOutcome {
                        cursor,
                        preferred_column: None,
                    });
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
                    return Some(PagedMotionOutcome {
                        cursor: self.selection_cursor(false),
                        preferred_column: None,
                    });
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
                Some(PagedMotionOutcome {
                    cursor: PagedCursor {
                        byte,
                        line,
                        column: Some(column),
                    },
                    preferred_column: None,
                })
            }
            PagedMotion::Vertical { down, .. } => {
                let target = if down {
                    (self.head_line + 1).min(self.source.line_index().line_count() - 1)
                } else {
                    self.head_line.saturating_sub(1)
                };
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
                Some(PagedMotionOutcome {
                    cursor: PagedCursor {
                        byte,
                        line: target,
                        column: Some(column),
                    },
                    preferred_column: Some(preferred),
                })
            }
            PagedMotion::Page { down, .. } => {
                let rows = self.visible_rows();
                let last = self.source.line_index().line_count().saturating_sub(1);
                let target = if down {
                    self.head_line.saturating_add(rows).min(last)
                } else {
                    self.head_line.saturating_sub(rows)
                };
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
                Some(PagedMotionOutcome {
                    cursor: PagedCursor {
                        byte,
                        line: target,
                        column: Some(column),
                    },
                    preferred_column: Some(preferred),
                })
            }
            PagedMotion::Word { left, .. } => {
                let (line, byte) = self.word_target(source, left)?;
                let column = source.column_at(line, byte);
                Some(PagedMotionOutcome {
                    cursor: PagedCursor { byte, line, column },
                    preferred_column: None,
                })
            }
            PagedMotion::DocumentBoundary { end, .. } => {
                let last = self.source.line_index().line_count().saturating_sub(1);
                let cursor = if end {
                    let range = source.line_byte_range(last)?;
                    PagedCursor {
                        byte: range.end,
                        line: last,
                        column: source.column_at(last, range.end),
                    }
                } else {
                    PagedCursor {
                        byte: 0,
                        line: 0,
                        column: Some(0),
                    }
                };
                Some(PagedMotionOutcome {
                    cursor,
                    preferred_column: None,
                })
            }
            PagedMotion::LineBoundary { end, .. } => {
                let range = source.line_byte_range(self.head_line)?;
                let byte = if end { range.end } else { range.start };
                let column = if end {
                    source.column_at(self.head_line, byte)?
                } else {
                    0
                };
                Some(PagedMotionOutcome {
                    cursor: PagedCursor {
                        byte,
                        line: self.head_line,
                        column: Some(column),
                    },
                    preferred_column: None,
                })
            }
        }
    }

    fn visible_rows(&self) -> usize {
        self.layout
            .borrow()
            .map(|metrics| {
                (metrics.bounds.size.height / metrics.line_height)
                    .floor()
                    .max(1.0) as usize
            })
            .unwrap_or(20)
            .max(1)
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
                let VisibleRow::Text(view) = source
                    .visible_line_windows(line..line + 1, 0..usize::MAX)
                    .into_iter()
                    .next()?
                else {
                    return None;
                };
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
                let VisibleRow::Text(view) = source
                    .visible_line_windows(previous..previous + 1, 0..usize::MAX)
                    .into_iter()
                    .next()?
                else {
                    return None;
                };
                line = previous;
                pos = view.byte_range().end;
            }
        } else {
            loop {
                let VisibleRow::Text(view) = source
                    .visible_line_windows(line..line + 1, 0..usize::MAX)
                    .into_iter()
                    .next()?
                else {
                    return None;
                };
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
        let (Some(states), Some(lease)) = (&self.view_states, &self.view_lease) else {
            return;
        };
        self.view_state_dirty = true;
        states.checkpoint(
            lease,
            EditorViewState::new(self.scroll_line, self.scroll_column)
                .with_wrap(self.wrap)
                .with_language_override(self.language_override)
                .with_scroll_unit(super::view_state::ScrollUnit::LogicalLine),
        );
    }

    fn ensure_cursor_visible(&mut self) {
        if self.closed {
            return;
        }
        let previous = (self.scroll_line, self.scroll_column);
        let Some(metrics) = *self.layout.borrow() else {
            return;
        };
        let visible_rows = (metrics.bounds.size.height / metrics.line_height)
            .floor()
            .max(1.0) as usize;
        if self.head_line < self.scroll_line {
            self.scroll_line = self.head_line;
        } else if self.head_line >= self.scroll_line + visible_rows {
            self.scroll_line = self.head_line + 1 - visible_rows;
        }
        let Some(column) = self.head_column else {
            if previous != (self.scroll_line, self.scroll_column) {
                self.persist_view_state();
            }
            return;
        };
        let visible_columns = metrics.visible_whole_columns();
        if column < self.scroll_column {
            self.scroll_column = column;
        } else if column > self.scroll_column.saturating_add(visible_columns) {
            self.scroll_column = column - visible_columns;
        }
        if previous != (self.scroll_line, self.scroll_column) {
            self.persist_view_state();
        }
    }

    fn byte_for_point(&self, point: gpui::Point<Pixels>) -> Option<PagedCursor> {
        let metrics = (*self.layout.borrow())?;
        let x = (point.x - metrics.bounds.origin.x).max(px(0.0));
        let y = (point.y - metrics.bounds.origin.y).max(px(0.0));
        let row = self.scroll_line + (y / metrics.line_height).floor() as usize;
        let line_count = self.source.line_index().line_count();
        if row >= line_count {
            // 分页正文最后一行之下的空白：选区落到解码文本末尾，而非源字节长度。
            let byte = self.source.line_index().total_utf8_bytes();
            return Some(PagedCursor {
                byte,
                line: line_count.saturating_sub(1),
                column: None,
            });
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
        let viewport_column = (x / metrics.cell_width).round() as usize;
        let target_column = self.scroll_column.saturating_add(viewport_column);
        let local = map.byte_at_column_from(line.text(), target_column, line.display_start())?;
        let column = map.column_at_from(line.text(), local, line.display_start())?;
        Some(PagedCursor {
            byte: line.byte_range().start + local,
            line: line.index(),
            column: Some(column),
        })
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
        self.wheel_remainder += pixels;
        let lines = (self.wheel_remainder / metrics.line_height.as_f32().max(1.0)).trunc() as i32;
        self.wheel_remainder -= lines as f32 * metrics.line_height.as_f32();
        let previous = self.scroll_line;
        if lines > 0 {
            self.scroll_line = self.scroll_line.saturating_sub(lines as usize);
        } else if lines < 0 {
            self.scroll_line = self
                .scroll_line
                .saturating_add(lines.unsigned_abs() as usize)
                .min(self.source.line_index().line_count().saturating_sub(1));
        }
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

    fn shape_line(
        line: VisibleLine,
        cache: &mut LayoutCache,
        window: &mut Window,
        font_size: Pixels,
        run: &TextRun,
    ) -> (ShapedLine, VisibleLine) {
        let layout_key = LineLayoutKey::new(line.text(), line.display_start(), &[]);
        let shaped = cache.get(&layout_key).unwrap_or_else(|| {
            let shaped = window.text_system().shape_line(
                line.text().to_owned().into(),
                font_size,
                std::slice::from_ref(run),
                None,
            );
            cache.insert(layout_key, shaped.clone());
            shaped
        });
        (shaped, line)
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
        let font_size = theme.mono_font_size;
        let banner_background = theme.muted;
        let banner_foreground = theme.warning_foreground;
        let language = cx
            .try_global::<Settings>()
            .map_or(crate::i18n::UiLanguage::EnUs, |settings| settings.language);
        let page_failed = language.text(Message::PagedPageFailed);
        let retry_label = language.text(Message::PagedRetry);
        let fingerprint = ThemeFingerprint {
            foreground,
            accent: theme.accent,
            muted_foreground: theme.muted_foreground,
            info_foreground: theme.info_foreground,
            success_foreground: theme.success_foreground,
            warning_foreground: theme.warning_foreground,
            mono_font_family: theme.mono_font_family.clone(),
            mono_font_size: font_size,
        };
        if self.theme_fingerprint.as_ref() != Some(&fingerprint) {
            self.theme_revision = self
                .theme_revision
                .checked_add(1)
                .expect("主题 revision 不得耗尽");
            self.theme_fingerprint = Some(fingerprint);
        }
        let font = Font {
            family: theme.mono_font_family.clone(),
            ..Font::default()
        };
        let run = TextRun {
            len: 0,
            font: font.clone(),
            color: foreground,
            background_color: None,
            underline: None,
            strikethrough: None,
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
                let line_height = px((font_size.as_f32() * 1.45).round().max(12.0));
                let sample = window.text_system().shape_line(
                    "M".into(),
                    font_size,
                    &[TextRun {
                        len: 1,
                        ..run.clone()
                    }],
                    None,
                );
                let cell_width = sample.width;
                *layout.borrow_mut() = Some(LayoutMetrics {
                    bounds,
                    cell_width,
                    line_height,
                });
                layout_cache.borrow_mut().activate(TextLayoutKey {
                    document_id,
                    language_revision: 0,
                    font: FontMetricsKey {
                        family: font.family.clone(),
                        font_size_bits: font_size.as_f32().to_bits(),
                        cell_width_bits: cell_width.as_f32().to_bits(),
                        line_height_bits: line_height.as_f32().to_bits(),
                    },
                    wrap_width_bits: bounds.size.width.as_f32().to_bits(),
                    soft_wrap: false,
                    first_visible_column: scroll_column,
                    dpi_bits: window.scale_factor().to_bits(),
                    theme_revision,
                });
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
                    .map(|row| {
                        let index = row.index();
                        let line = match row {
                            VisibleRow::Text(line) => {
                                let run = TextRun {
                                    len: line.text().len(),
                                    ..run.clone()
                                };
                                Some(Self::shape_line(line, &mut cache, window, font_size, &run))
                            }
                            VisibleRow::Loading { .. } => None,
                        };
                        (index, line)
                    })
                    .collect();
                PagedPaintFrame {
                    cell_width,
                    line_height,
                    selection,
                    rows,
                }
            },
            move |bounds, frame, window, cx| {
                window.with_content_mask(Some(ContentMask { bounds }), |window| {
                    let map = DisplayMap::new(4);
                    for (row, (_, line)) in frame.rows.iter().enumerate() {
                        if let Some((_, line)) = line {
                            let range = line.byte_range();
                            let start = frame.selection.start.max(range.start);
                            let end = frame.selection.end.min(range.end);
                            if start < end
                                && let (Some(x0), Some(x1)) = (
                                    map.column_at_from(
                                        line.text(),
                                        start - range.start,
                                        line.display_start(),
                                    ),
                                    map.column_at_from(
                                        line.text(),
                                        end - range.start,
                                        line.display_start(),
                                    ),
                                )
                            {
                                #[cfg(all(test, feature = "gpui-test-support"))]
                                {
                                    *painted_selection_quads_paint.borrow_mut() += 1;
                                }
                                window.paint_quad(fill(
                                    gpui::Bounds {
                                        origin: point(
                                            bounds.origin.x
                                                + frame.cell_width
                                                    * (x0 as f32 - scroll_column as f32),
                                            bounds.origin.y + frame.line_height * row as f32,
                                        ),
                                        size: size(
                                            frame.cell_width * (x1 - x0) as f32,
                                            frame.line_height,
                                        ),
                                    },
                                    selection_color,
                                ));
                            }
                        }
                    }
                    for (row, (_, line)) in frame.rows.iter().enumerate() {
                        if let Some((shaped, line)) = line {
                            let origin = point(
                                bounds.origin.x
                                    + frame.cell_width
                                        * (line.display_start() as f32 - scroll_column as f32),
                                bounds.origin.y + frame.line_height * row as f32,
                            );
                            let _ = shaped.paint(
                                origin,
                                frame.line_height,
                                TextAlign::Left,
                                None,
                                window,
                                cx,
                            );
                        }
                    }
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
        root.key_context("DocumentText")
            .track_focus(&self.focus)
            .size_full()
            .on_action(cx.listener(|view, _: &MoveLeft, _, cx| {
                view.start_motion(
                    PagedMotion::Horizontal {
                        left: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveRight, _, cx| {
                view.start_motion(
                    PagedMotion::Horizontal {
                        left: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveUp, _, cx| {
                view.start_motion(
                    PagedMotion::Vertical {
                        down: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveDown, _, cx| {
                view.start_motion(
                    PagedMotion::Vertical {
                        down: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectLeft, _, cx| {
                view.start_motion(
                    PagedMotion::Horizontal {
                        left: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectRight, _, cx| {
                view.start_motion(
                    PagedMotion::Horizontal {
                        left: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectUp, _, cx| {
                view.start_motion(
                    PagedMotion::Vertical {
                        down: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectDown, _, cx| {
                view.start_motion(
                    PagedMotion::Vertical {
                        down: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToStartOfLine, _, cx| {
                view.start_motion(
                    PagedMotion::LineBoundary {
                        end: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToEndOfLine, _, cx| {
                view.start_motion(
                    PagedMotion::LineBoundary {
                        end: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToStartOfLine, _, cx| {
                view.start_motion(
                    PagedMotion::LineBoundary {
                        end: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToEndOfLine, _, cx| {
                view.start_motion(
                    PagedMotion::LineBoundary {
                        end: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MovePageUp, _, cx| {
                view.start_motion(
                    PagedMotion::Page {
                        down: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MovePageDown, _, cx| {
                view.start_motion(
                    PagedMotion::Page {
                        down: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectPageUp, _, cx| {
                view.start_motion(
                    PagedMotion::Page {
                        down: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectPageDown, _, cx| {
                view.start_motion(
                    PagedMotion::Page {
                        down: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToPreviousWord, _, cx| {
                view.start_motion(
                    PagedMotion::Word {
                        left: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToNextWord, _, cx| {
                view.start_motion(
                    PagedMotion::Word {
                        left: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToPreviousWordStart, _, cx| {
                view.start_motion(
                    PagedMotion::Word {
                        left: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToNextWordEnd, _, cx| {
                view.start_motion(
                    PagedMotion::Word {
                        left: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToStart, _, cx| {
                view.start_motion(
                    PagedMotion::DocumentBoundary {
                        end: false,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &MoveToEnd, _, cx| {
                view.start_motion(
                    PagedMotion::DocumentBoundary {
                        end: true,
                        select: false,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToStart, _, cx| {
                view.start_motion(
                    PagedMotion::DocumentBoundary {
                        end: false,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectToEnd, _, cx| {
                view.start_motion(
                    PagedMotion::DocumentBoundary {
                        end: true,
                        select: true,
                    },
                    cx,
                );
            }))
            .on_action(cx.listener(|view, _: &SelectAll, _, cx| view.select_all(cx)))
            .on_action(cx.listener(|view, _: &Copy, _, cx| view.copy(cx)))
            .on_mouse_down(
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
