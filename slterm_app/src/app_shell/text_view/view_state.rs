//! Editor 滚动状态的强类型 DTO、恢复缓存与统一写通道。

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;

use gpui::{ListOffset, px};
use serde::{Deserialize, Serialize};
use slterm_document::{DocumentId, LanguageId, MarkdownDocument};
use slterm_workspace::{
    ProjectId, ViewKey, ViewKeyKind, ViewState, ViewStateDecodeError, ViewStateRegistry,
    ViewStateSchema,
};

use crate::persistence::workspace_writer::WorkspaceWriterClient;

macro_rules! view_state_field {
    ($with:ident, $get:ident, $field:ident, $ty:ty) => {
        pub(crate) fn $with(mut self, value: $ty) -> Self {
            self.$field = value;
            self
        }

        pub(crate) const fn $get(&self) -> $ty {
            self.$field
        }
    };
}

/// 阅读位置坐标单位；Editor 与 Paged 都持久化逻辑行，显示行只在有索引时换算。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ScrollUnit {
    #[default]
    LogicalLine,
    DisplayRow,
}

/// 只保存语言覆盖、软换行与阅读位置；选区、目标列、IME 与待续动作均为瞬态。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct EditorViewState {
    scroll_line: u64,
    scroll_column: u64,
    #[serde(default, skip_serializing_if = "is_false")]
    wrap: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    language_override: Option<LanguageId>,
    scroll_unit: ScrollUnit,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl EditorViewState {
    pub(crate) fn new(scroll_line: usize, scroll_column: usize) -> Self {
        Self {
            scroll_line: scroll_line as u64,
            scroll_column: scroll_column as u64,
            wrap: false,
            language_override: None,
            scroll_unit: ScrollUnit::LogicalLine,
        }
    }

    view_state_field!(with_wrap, wrap, wrap, bool);
    view_state_field!(with_scroll_unit, scroll_unit, scroll_unit, ScrollUnit);
    view_state_field!(
        with_language_override,
        language_override,
        language_override,
        Option<LanguageId>
    );

    pub(crate) fn scroll_line(self) -> usize {
        usize::try_from(self.scroll_line).unwrap_or(usize::MAX)
    }

    pub(crate) fn scroll_column(self) -> usize {
        usize::try_from(self.scroll_column).unwrap_or(usize::MAX)
    }

    /// 视图写盘统一使用逻辑行坐标，并携带当前换行与语言覆盖。
    pub(crate) fn reading(
        scroll_line: usize,
        scroll_column: usize,
        wrap: bool,
        language_override: Option<LanguageId>,
    ) -> Self {
        Self::new(scroll_line, scroll_column)
            .with_wrap(wrap)
            .with_language_override(language_override)
            .with_scroll_unit(ScrollUnit::LogicalLine)
    }
}

/// 恢复位置中的逻辑行；显示行记录无换算索引时退回顶部。
pub(crate) fn restored_logical_line(state: &EditorViewState) -> usize {
    match state.scroll_unit() {
        ScrollUnit::LogicalLine => state.scroll_line(),
        ScrollUnit::DisplayRow => 0,
    }
}

/// 恢复的滚动行与列按正文上界夹紧；坏记录不得以 usize::MAX 进入绘制。
pub(crate) fn restored_scroll_position(
    state: &EditorViewState,
    max_line: usize,
    total_bytes: usize,
) -> (usize, usize) {
    (
        restored_logical_line(state).min(max_line),
        state
            .scroll_column()
            .min(total_bytes.saturating_mul(super::metrics::MAX_DISPLAY_COLUMNS_PER_BYTE)),
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum MarkdownMode {
    Source,
    #[default]
    Render,
}

/// 持久阅读位置使用标题锚点与相对块序；绝对位置仅供锚点消失后的比例回退。
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MarkdownReadingPosition {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor: Option<String>,
    block_offset: u64,
    block_index: u64,
    document_blocks: u64,
    offset_in_block: u32,
}

impl MarkdownReadingPosition {
    pub(crate) fn capture(
        block_index: usize,
        offset_in_block: u32,
        document: &MarkdownDocument,
    ) -> Self {
        let heading = document
            .headings()
            .iter()
            .rfind(|heading| heading.block().index() <= block_index);
        Self {
            anchor: heading.map(|heading| heading.anchor().to_owned()),
            block_offset: heading.map_or(block_index, |heading| {
                block_index.saturating_sub(heading.block().index())
            }) as u64,
            block_index: block_index as u64,
            document_blocks: document.blocks().len() as u64,
            offset_in_block,
        }
    }

    pub(crate) fn resolve(&self, document: &MarkdownDocument) -> ListOffset {
        let count = document.blocks().len();
        let item_ix = if count == 0 {
            0
        } else if let Some(heading) = self.anchor.as_deref().and_then(|anchor| {
            document
                .headings()
                .iter()
                .find(|heading| heading.anchor() == anchor)
        }) {
            heading
                .block()
                .index()
                .saturating_add(self.block_offset as usize)
                .min(count - 1)
        } else if self.document_blocks == 0 {
            self.block_index as usize
        } else {
            ((self.block_index as u128 * count as u128) / self.document_blocks as u128) as usize
        }
        .min(count.saturating_sub(1));
        ListOffset {
            item_ix,
            offset_in_item: px(self.offset_in_block as f32),
        }
    }
}

/// Markdown 与源码子视图共享同一 ViewKey，但各自只更新所属字段。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct MarkdownViewState {
    #[serde(default)]
    mode: MarkdownMode,
    #[serde(default = "default_markdown_outline")]
    outline: bool,
    #[serde(default = "default_markdown_zoom")]
    zoom: u16,
    #[serde(default)]
    reading: MarkdownReadingPosition,
    #[serde(default)]
    source: EditorViewState,
}

const fn default_markdown_outline() -> bool {
    true
}

const fn default_markdown_zoom() -> u16 {
    1_000
}

impl Default for MarkdownViewState {
    fn default() -> Self {
        Self::new(MarkdownMode::Render)
    }
}

impl MarkdownViewState {
    pub(crate) fn new(mode: MarkdownMode) -> Self {
        Self {
            mode,
            outline: default_markdown_outline(),
            zoom: default_markdown_zoom(),
            reading: MarkdownReadingPosition::default(),
            source: EditorViewState::default(),
        }
    }

    view_state_field!(with_outline, outline_visible, outline, bool);

    pub(crate) const fn mode(&self) -> MarkdownMode {
        self.mode
    }

    pub(crate) fn with_zoom(mut self, zoom: u16) -> Self {
        self.zoom = zoom.clamp(250, 4_000);
        self
    }

    pub(crate) fn zoom_in(self) -> Self {
        let zoom = (self.zoom as u32 * 11 / 10).min(4_000) as u16;
        self.with_zoom(zoom)
    }

    pub(crate) fn zoom_out(self) -> Self {
        let zoom = (self.zoom as u32 * 10 / 11).max(250) as u16;
        self.with_zoom(zoom)
    }

    pub(crate) fn with_source(mut self, source: EditorViewState) -> Self {
        self.source = source;
        self
    }

    pub(crate) fn with_reading(mut self, reading: MarkdownReadingPosition) -> Self {
        self.reading = reading;
        self
    }

    pub(crate) const fn zoom(&self) -> u16 {
        self.zoom
    }

    pub(crate) fn source(&self) -> EditorViewState {
        self.source
    }

    pub(crate) fn reading(&self) -> &MarkdownReadingPosition {
        &self.reading
    }

    fn is_valid(&self) -> bool {
        (250..=4_000).contains(&self.zoom)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DiffViewMode {
    #[default]
    SideBySide,
    Inline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum DiffCollapsedSide {
    Head,
    Worktree,
}

/// Diff 专属展示参数与固定绑定；正文视图滚动和全部瞬态不进入该 DTO。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiffViewState {
    binding: String,
    #[serde(default)]
    mode: DiffViewMode,
    #[serde(default = "default_diff_sync_scroll")]
    sync_scroll: bool,
    #[serde(default = "default_diff_split_ratio")]
    split_ratio: f32,
    #[serde(default)]
    collapsed: Option<DiffCollapsedSide>,
    #[serde(default)]
    swapped: bool,
    #[serde(default)]
    whitespace: slterm_document::DiffWhitespaceMode,
    #[serde(default)]
    collapse_unchanged: bool,
    #[serde(default)]
    source: DiffSourceViewState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct DiffSourceViewState {
    #[serde(default)]
    language_override: Option<LanguageId>,
}

const fn default_diff_sync_scroll() -> bool {
    true
}

const fn default_diff_split_ratio() -> f32 {
    0.5
}

/// 分栏比例的持久合法范围；拖动与恢复共用同一夹取边界。
const DIFF_SPLIT_RATIO_RANGE: std::ops::RangeInclusive<f32> = 0.2..=0.8;

/// 拖动预览与持久提交共用的唯一夹取函数。
pub(crate) fn clamp_diff_split_ratio(ratio: f32) -> f32 {
    ratio.clamp(
        *DIFF_SPLIT_RATIO_RANGE.start(),
        *DIFF_SPLIT_RATIO_RANGE.end(),
    )
}

impl DiffViewState {
    pub(crate) fn new(binding: slterm_document::DiffBinding) -> Self {
        let binding = slterm_workspace::diff_binding_to_canonical_json(&binding)
            .expect("已校验的 DiffBinding 必须可编码");
        Self {
            binding,
            mode: DiffViewMode::SideBySide,
            sync_scroll: true,
            split_ratio: default_diff_split_ratio(),
            collapsed: None,
            swapped: false,
            whitespace: slterm_document::DiffWhitespaceMode::Exact,
            collapse_unchanged: false,
            source: DiffSourceViewState::default(),
        }
    }

    pub(crate) fn with_binding(mut self, binding: slterm_document::DiffBinding) -> Self {
        self.binding = slterm_workspace::diff_binding_to_canonical_json(&binding)
            .expect("已复核的 DiffBinding 必须可编码");
        self
    }

    pub(crate) fn binding(
        &self,
    ) -> Result<slterm_document::DiffBinding, slterm_workspace::DiffBindingError> {
        slterm_workspace::diff_binding_from_canonical_json(&self.binding)
    }

    fn is_valid(&self) -> bool {
        self.binding().is_ok() && DIFF_SPLIT_RATIO_RANGE.contains(&self.split_ratio)
    }

    view_state_field!(with_mode, mode, mode, DiffViewMode);
    view_state_field!(with_sync_scroll, sync_scroll, sync_scroll, bool);
    view_state_field!(
        with_collapsed,
        collapsed,
        collapsed,
        Option<DiffCollapsedSide>
    );
    view_state_field!(with_swapped, swapped, swapped, bool);
    view_state_field!(
        with_whitespace,
        whitespace,
        whitespace,
        slterm_document::DiffWhitespaceMode
    );
    view_state_field!(
        with_collapse_unchanged,
        collapse_unchanged,
        collapse_unchanged,
        bool
    );

    /// 拖动预览与持久提交共用同一夹取；非法输入不得进入 DTO。
    pub(crate) fn with_split_ratio(mut self, ratio: f32) -> Self {
        self.split_ratio = clamp_diff_split_ratio(ratio);
        self
    }

    pub(crate) const fn split_ratio(&self) -> f32 {
        self.split_ratio
    }

    /// Diff 两侧强制不自动换行，只保留语言覆盖。
    pub(crate) fn with_source(mut self, source: EditorViewState) -> Self {
        self.source.language_override = source.language_override();
        self
    }

    pub(crate) fn source(&self) -> EditorViewState {
        EditorViewState::new(0, 0).with_language_override(self.source.language_override)
    }
}

#[derive(Clone, Debug)]
enum StoredDocumentViewState {
    Editor(EditorViewState),
    Markdown(MarkdownViewState),
    Diff(DiffViewState),
}

fn encode_document_view_state(state: &StoredDocumentViewState) -> serde_json::Value {
    match state {
        StoredDocumentViewState::Editor(state) => serde_json::to_value(state),
        StoredDocumentViewState::Markdown(state) => serde_json::to_value(state),
        StoredDocumentViewState::Diff(state) => serde_json::to_value(state),
    }
    .expect("Document ViewState 必须可编码")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct EditorKey {
    kind: ViewKeyKind,
    project_id: ProjectId,
    document_id: DocumentId,
}

impl EditorKey {
    fn new(key: &ViewKey) -> Self {
        let (kind, project_id, document_id) = match key {
            ViewKey::Editor {
                project_id,
                document_id,
            } => (ViewKeyKind::Editor, project_id, document_id),
            ViewKey::Markdown {
                project_id,
                document_id,
            } => (ViewKeyKind::Markdown, project_id, document_id),
            ViewKey::Diff {
                project_id,
                document_id,
            } => (ViewKeyKind::Diff, project_id, document_id),
            _ => panic!("EditorViewStateStore 只接受 Document 文本 ViewKey"),
        };
        Self {
            kind,
            project_id: *project_id,
            document_id: *document_id,
        }
    }

    fn view_key(self) -> ViewKey {
        match self.kind {
            ViewKeyKind::Editor => ViewKey::Editor {
                project_id: self.project_id,
                document_id: self.document_id,
            },
            ViewKeyKind::Markdown => ViewKey::Markdown {
                project_id: self.project_id,
                document_id: self.document_id,
            },
            ViewKeyKind::Diff => ViewKey::Diff {
                project_id: self.project_id,
                document_id: self.document_id,
            },
            _ => unreachable!("EditorKey 只构造 Document 文本视图"),
        }
    }
}

fn decode_editor_view_state(
    key: &ViewKey,
    text: &str,
) -> Result<serde_json::Value, ViewStateDecodeError> {
    use ViewStateDecodeError::Invalid;

    match key {
        ViewKey::Editor { .. } => {
            let state: EditorViewState = serde_json::from_str(text).map_err(|_| Invalid)?;
            serde_json::to_value(state).map_err(|_| Invalid)
        }
        ViewKey::Diff { .. } => {
            let state: DiffViewState = serde_json::from_str(text).map_err(|_| Invalid)?;
            if !state.is_valid() {
                return Err(Invalid);
            }
            serde_json::to_value(state).map_err(|_| Invalid)
        }
        ViewKey::Markdown { .. } => {
            let state: MarkdownViewState = serde_json::from_str(text).map_err(|_| Invalid)?;
            if !state.is_valid() {
                return Err(Invalid);
            }
            serde_json::to_value(state).map_err(|_| Invalid)
        }
        _ => Err(Invalid),
    }
}

/// Editor、Markdown 与 Diff 按完整 ViewKey 解码各自专属 DTO。
pub(crate) fn document_view_state_schemas() -> Vec<ViewStateSchema> {
    [
        ViewKeyKind::Editor,
        ViewKeyKind::Markdown,
        ViewKeyKind::Diff,
    ]
    .map(|kind| ViewStateSchema::new(kind, decode_editor_view_state))
    .into_iter()
    .collect()
}

#[derive(Clone, Debug)]
pub(crate) struct EditorViewStateLease {
    key: ViewKey,
    generation: u64,
}

impl EditorViewStateLease {
    pub(crate) fn key(&self) -> &ViewKey {
        &self.key
    }
}

#[derive(Default)]
struct SharedEditorViewStates {
    restored: BTreeMap<EditorKey, StoredDocumentViewState>,
    generations: BTreeMap<EditorKey, u64>,
    dirty: BTreeSet<EditorKey>,
    pending_final: BTreeMap<EditorKey, ViewState>,
    removed_projects: BTreeSet<ProjectId>,
}

/// 同一 ViewKey 的关闭重开与重启恢复共用一份状态事实。
#[derive(Clone)]
pub(crate) struct EditorViewStateStore {
    registry: Arc<ViewStateRegistry>,
    writer: Option<WorkspaceWriterClient>,
    shared: Rc<RefCell<SharedEditorViewStates>>,
}

#[derive(Clone)]
pub(crate) struct DocumentViewStateBinding {
    view_key: ViewKey,
    view_states: EditorViewStateStore,
    view_lease: EditorViewStateLease,
}

impl DocumentViewStateBinding {
    pub(crate) fn new(view_key: ViewKey, view_states: EditorViewStateStore) -> Self {
        let view_lease = view_states.lease(&view_key);
        Self {
            view_key,
            view_states,
            view_lease,
        }
    }

    pub(crate) fn view_key(&self) -> &ViewKey {
        &self.view_key
    }

    pub(crate) fn view_states(&self) -> &EditorViewStateStore {
        &self.view_states
    }

    pub(crate) fn into_parts(self) -> (ViewKey, EditorViewStateStore, EditorViewStateLease) {
        (self.view_key, self.view_states, self.view_lease)
    }
}

/// 视图持有的可选存储与租约：续租只对同时存在两者生效。
pub(crate) fn renew_lease(
    states: &Option<EditorViewStateStore>,
    lease: &mut Option<EditorViewStateLease>,
) {
    if let (Some(states), Some(lease)) = (states, lease) {
        states.renew(lease);
    }
}

/// 供复合视图共享同一租约；任一缺失时不提供访问句柄。
pub(crate) fn shared_access(
    states: &Option<EditorViewStateStore>,
    lease: &Option<EditorViewStateLease>,
) -> Option<(EditorViewStateStore, EditorViewStateLease)> {
    Some((states.clone()?, lease.clone()?))
}

/// 写入阅读状态；返回是否存在租约及状态是否与已存记录不同。
pub(crate) fn checkpoint_reading(
    states: &Option<EditorViewStateStore>,
    lease: &Option<EditorViewStateLease>,
    next: EditorViewState,
) -> Option<bool> {
    let (states, lease) = (states.as_ref()?, lease.as_ref()?);
    let changed = states.state(lease.key()) != next;
    states.checkpoint(lease, next);
    Some(changed)
}

impl EditorViewStateStore {
    pub(crate) fn new(
        registry: Arc<ViewStateRegistry>,
        writer: Option<WorkspaceWriterClient>,
    ) -> Self {
        Self {
            registry,
            writer,
            shared: Rc::default(),
        }
    }

    #[cfg(all(test, feature = "gpui-test-support"))]
    pub(crate) fn transient() -> Self {
        let registry = ViewStateRegistry::new(&document_view_state_schemas())
            .expect("Document 文本 ViewState schema 封闭注册不得重复");
        Self::new(Arc::new(registry), None)
    }

    pub(crate) fn restore(&self, key: ViewKey, state: EditorViewState) {
        let key = EditorKey::new(&key);
        self.shared
            .borrow_mut()
            .restored
            .insert(key, StoredDocumentViewState::Editor(state));
    }

    pub(crate) fn restore_markdown(&self, key: ViewKey, state: MarkdownViewState) {
        let key = EditorKey::new(&key);
        self.shared
            .borrow_mut()
            .restored
            .insert(key, StoredDocumentViewState::Markdown(state));
    }

    pub(crate) fn restore_diff(&self, key: ViewKey, state: DiffViewState) {
        let key = EditorKey::new(&key);
        self.shared
            .borrow_mut()
            .restored
            .insert(key, StoredDocumentViewState::Diff(state));
    }

    pub(crate) fn lease(&self, key: &ViewKey) -> EditorViewStateLease {
        let id = EditorKey::new(key);
        let generation = {
            let mut shared = self.shared.borrow_mut();
            let current = shared.generations.entry(id).or_insert(0);
            *current = current.checked_add(1).expect("Editor 视图代次不得耗尽");
            *current
        };
        EditorViewStateLease {
            key: key.clone(),
            generation,
        }
    }

    /// 失败回滚后为仍存活的旧视图重新取得最新租约。
    pub(crate) fn renew(&self, lease: &mut EditorViewStateLease) {
        *lease = self.lease(&lease.key.clone());
    }

    pub(crate) fn state(&self, key: &ViewKey) -> EditorViewState {
        let id = EditorKey::new(key);
        match self.shared.borrow().restored.get(&id) {
            Some(StoredDocumentViewState::Editor(state)) => *state,
            Some(StoredDocumentViewState::Markdown(state)) => state.source(),
            Some(StoredDocumentViewState::Diff(state)) => state.source(),
            None => EditorViewState::default(),
        }
    }

    pub(crate) fn markdown_state(&self, key: &ViewKey) -> MarkdownViewState {
        let id = EditorKey::new(key);
        match self.shared.borrow().restored.get(&id) {
            Some(StoredDocumentViewState::Markdown(state)) => state.clone(),
            _ => MarkdownViewState::default(),
        }
    }

    pub(crate) fn diff_state(&self, key: &ViewKey) -> Option<DiffViewState> {
        let id = EditorKey::new(key);
        match self.shared.borrow().restored.get(&id) {
            Some(StoredDocumentViewState::Diff(state)) => Some(state.clone()),
            _ => None,
        }
    }

    pub(crate) fn remove_project(&self, project_id: ProjectId) {
        let mut shared = self.shared.borrow_mut();
        shared.removed_projects.insert(project_id);
        shared
            .restored
            .retain(|key, _| key.project_id != project_id);
        shared.dirty.retain(|key| key.project_id != project_id);
        shared
            .generations
            .retain(|key, _| key.project_id != project_id);
        shared
            .pending_final
            .retain(|key, _| key.project_id != project_id);
    }

    pub(crate) fn checkpoint(&self, lease: &EditorViewStateLease, state: EditorViewState) {
        let state = match lease.key() {
            ViewKey::Markdown { .. } => StoredDocumentViewState::Markdown(
                self.markdown_state(lease.key()).with_source(state),
            ),
            ViewKey::Diff { .. } => {
                let Some(current) = self.diff_state(lease.key()) else {
                    log::warn!("Diff ViewState 缺少固定绑定，拒绝无身份写入");
                    return;
                };
                let next = current.clone().with_source(state);
                if next == current {
                    // Diff 滚动是瞬态；没有改变持久字段时不产生写盘。
                    return;
                }
                StoredDocumentViewState::Diff(next)
            }
            _ => {
                if self.state(lease.key()) == state {
                    // 未编辑恢复态与无实际变化的滚动不产生写盘。
                    return;
                }
                StoredDocumentViewState::Editor(state)
            }
        };
        self.checkpoint_state(lease, state);
    }

    pub(crate) fn checkpoint_markdown(
        &self,
        lease: &EditorViewStateLease,
        state: MarkdownViewState,
    ) {
        let state = state.with_source(self.state(lease.key()));
        if self.markdown_state(lease.key()) == state {
            // 未改变阅读态/形态的检查点（如重复滚动路径）不产生写盘。
            return;
        }
        self.checkpoint_state(lease, StoredDocumentViewState::Markdown(state));
    }

    #[allow(dead_code)] // 消费点归 Diff 展示参数的显式编辑。
    pub(crate) fn checkpoint_diff(&self, lease: &EditorViewStateLease, state: DiffViewState) {
        if self.diff_state(lease.key()).as_ref() == Some(&state) {
            return;
        }
        self.checkpoint_state(lease, StoredDocumentViewState::Diff(state));
    }

    fn checkpoint_state(&self, lease: &EditorViewStateLease, state: StoredDocumentViewState) {
        let key = lease.key();
        let id = EditorKey::new(key);
        let current = {
            let shared = self.shared.borrow();
            !shared.removed_projects.contains(&id.project_id)
                && shared.generations.get(&id) == Some(&lease.generation)
        };
        if !current {
            return;
        }
        let value = encode_document_view_state(&state);
        let persisted = match ViewState::new(key, value, &self.registry) {
            Ok(state) => state,
            Err(error) => {
                log::warn!("could not encode Document ViewState: {error}");
                return;
            }
        };
        {
            let mut shared = self.shared.borrow_mut();
            shared.restored.insert(id, state);
            shared.dirty.insert(id);
        }
        let Some(writer) = &self.writer else {
            return;
        };
        match writer.save_view_state(key, &persisted) {
            Ok(()) => {
                self.shared.borrow_mut().pending_final.remove(&id);
            }
            Err(error) => {
                self.shared.borrow_mut().pending_final.insert(id, persisted);
                log::warn!("could not queue Document ViewState: {error}");
            }
        }
    }

    /// 只提交显式变更与曾拒收的副本；启动默认态不得回写。
    pub(crate) fn final_states(&self) -> Vec<(ViewKey, ViewState)> {
        let mut final_states = self.shared.borrow().pending_final.clone();
        let dirty = self.shared.borrow().dirty.clone();
        for id in dirty {
            let Some(state) = self.shared.borrow().restored.get(&id).cloned() else {
                continue;
            };
            let key = id.view_key();
            let value = encode_document_view_state(&state);
            match ViewState::new(&key, value, &self.registry) {
                Ok(state) => {
                    final_states.insert(id, state);
                }
                Err(error) => log::warn!("could not encode final Document ViewState: {error}"),
            }
        }
        final_states
            .into_iter()
            .map(|(id, state)| (id.view_key(), state))
            .collect()
    }

    pub(crate) fn final_submitted(&self, key: &ViewKey) {
        let id = EditorKey::new(key);
        let mut shared = self.shared.borrow_mut();
        shared.dirty.remove(&id);
        shared.pending_final.remove(&id);
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use slterm_path::AppPaths;
    use slterm_workspace::{ViewState, ViewStateRegistry};

    use crate::persistence::workspace::WorkspaceDatabase;
    use crate::persistence::workspace_writer::{WorkspaceWriter, WorkspaceWriterError};

    use super::{EditorViewState, EditorViewStateStore, document_view_state_schemas};

    fn key() -> slterm_workspace::ViewKey {
        slterm_workspace::ViewKey::Editor {
            project_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0e2b".parse().unwrap(),
            document_id: "018f2f7c-8f5a-7c3d-9e2b-4a6f8c1d0f2a".parse().unwrap(),
        }
    }

    #[test]
    fn editor_view_state_rejects_unknown_and_transient_fields() {
        let registry = ViewStateRegistry::new(&document_view_state_schemas()).unwrap();
        let valid = ViewState::new(
            &key(),
            json!({"scroll_line": 3, "scroll_column": 4, "scroll_unit": "logical_line"}),
            &registry,
        )
        .unwrap();
        assert!(valid.to_canonical_json().unwrap().contains("scroll_line"));
        for state in [
            json!({"scroll_line": 3}),
            json!({"scroll_column": 4, "scroll_unit": "logical_line"}),
            json!({"scroll_line": 3, "scroll_column": 4}),
            json!({"scroll_line": 3, "scroll_column": 4, "scroll_unit": "logical_line", "selection": [1, 2]}),
            json!({"scroll_line": 3, "scroll_column": 4, "scroll_unit": "logical_line", "pending_motion": true}),
            json!({"scroll_line": 3, "scroll_column": 4, "scroll_unit": "logical_line", "language_override": "unknown"}),
        ] {
            assert!(ViewState::new(&key(), state, &registry).is_err());
        }
    }

    #[test]
    fn editor_view_state_queue_full_preserves_latest_final_state() {
        let temp = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(temp.path().join("config"), temp.path().join("local")).unwrap();
        let registry =
            std::sync::Arc::new(ViewStateRegistry::new(&document_view_state_schemas()).unwrap());
        let writer = WorkspaceWriter::start(paths.clone()).unwrap();
        let client = writer.client();
        let key = key();
        let initial = ViewState::new(
            &key,
            json!({"scroll_line": 1, "scroll_column": 1, "scroll_unit": "logical_line"}),
            &registry,
        )
        .unwrap();

        // 阻塞真实写线程的落盘，再填满普通命令队列。
        let block = crate::persistence::workspace::test_faults::WriteBlock::engage();
        client.save_view_state(&key, &initial).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(600));
        let mut responses = Vec::new();
        loop {
            match client.delete_side_view_state(slterm_workspace::SideViewId::Explorer) {
                Ok(response) => responses.push(response),
                Err(WorkspaceWriterError::QueueFull) => break,
                Err(error) => panic!("填充写队列失败: {error}"),
            }
        }
        assert!(!responses.is_empty());

        let store = EditorViewStateStore::new(registry.clone(), Some(client.clone()));
        let lease = store.lease(&key);
        store.checkpoint(&lease, EditorViewState::new(3, 4));
        assert_eq!(store.shared.borrow().pending_final.len(), 1);

        drop(block);
        for response in responses {
            response
                .recv_timeout(std::time::Duration::from_secs(3))
                .unwrap()
                .unwrap();
        }

        // 后续普通入队成功必须作废旧拒收副本，而不是在退出时复活旧滚动位置。
        store.checkpoint(&lease, EditorViewState::new(5, 6));
        assert!(store.shared.borrow().pending_final.is_empty());
        let final_states = store.final_states();
        assert_eq!(final_states.len(), 1);
        client
            .save_final_view_state(&final_states[0].0, &final_states[0].1)
            .unwrap();
        store.final_submitted(&key);
        writer.flush().unwrap();

        let observer = WorkspaceDatabase::open(&paths).unwrap();
        let persisted = observer.view_state(&key, &registry).unwrap().unwrap();
        let decoded =
            serde_json::from_value::<EditorViewState>(persisted.state.into_state()).unwrap();
        assert_eq!(decoded, EditorViewState::new(5, 6));
        let reloaded = EditorViewStateStore::new(registry, None);
        reloaded.restore(key.clone(), decoded);
        assert_eq!(reloaded.state(&key), EditorViewState::new(5, 6));
        writer.shutdown().unwrap();
    }

    #[test]
    fn stale_editor_view_state_lease_cannot_overwrite_current_state() {
        let registry =
            std::sync::Arc::new(ViewStateRegistry::new(&document_view_state_schemas()).unwrap());
        let store = EditorViewStateStore::new(registry, None);
        let old_lease = store.lease(&key());
        store.checkpoint(&old_lease, super::EditorViewState::new(1, 1));
        let current_lease = store.lease(&key());
        store.checkpoint(&current_lease, super::EditorViewState::new(2, 2));

        store.checkpoint(&old_lease, super::EditorViewState::new(3, 3));
        drop(old_lease);

        let current = store.state(&key());
        assert_eq!((current.scroll_line(), current.scroll_column()), (2, 2));
        let final_states = store.final_states();
        assert_eq!(final_states.len(), 1);
        assert_eq!(
            final_states[0].1.to_canonical_json().unwrap(),
            format!(
                r#"{{"key":{},"kind":"editor","state":{{"scroll_line":2,"scroll_column":2,"scroll_unit":"logical_line"}},"version":1}}"#,
                key().to_canonical_json().unwrap()
            )
        );
    }
}
