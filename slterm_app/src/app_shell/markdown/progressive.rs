//! Markdown 大文档门禁与可取消的视口分片调度。

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;
use std::sync::Arc;

use ropey::Rope;
use slterm_document::{BlockId, MarkdownBlock, MarkdownDocument};

use crate::app_shell::text_view::MarkdownMode;

const PROGRESSIVE_SOURCE_BYTES: usize = 5_000_000;
const FORBIDDEN_SOURCE_BYTES: usize = 50_000_000;
const PROGRESSIVE_SOURCE_LINES: usize = 100_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownRenderDecision {
    Source,
    Progressive,
    Forbidden,
}

pub(crate) struct MarkdownRenderGate;

impl MarkdownRenderGate {
    pub(crate) fn evaluate(
        source_bytes: usize,
        source_lines: usize,
        mode: MarkdownMode,
        allow_large_document: bool,
    ) -> MarkdownRenderDecision {
        if source_bytes > FORBIDDEN_SOURCE_BYTES {
            return MarkdownRenderDecision::Forbidden;
        }
        if mode == MarkdownMode::Source {
            return MarkdownRenderDecision::Source;
        }
        if (source_bytes > PROGRESSIVE_SOURCE_BYTES || source_lines > PROGRESSIVE_SOURCE_LINES)
            && !allow_large_document
        {
            return MarkdownRenderDecision::Source;
        }
        MarkdownRenderDecision::Progressive
    }
}

#[derive(Clone, Debug)]
pub(crate) struct BlockRenderTask {
    document_revision: u64,
    render_generation: u64,
    block: MarkdownBlock,
    source: String,
}

impl BlockRenderTask {
    pub(crate) fn document_revision(&self) -> u64 {
        self.document_revision
    }

    pub(crate) fn render_generation(&self) -> u64 {
        self.render_generation
    }

    pub(crate) fn block(&self) -> &MarkdownBlock {
        &self.block
    }
}

pub(crate) struct BlockCompletion {
    block: BlockId,
    document_revision: u64,
    render_generation: u64,
    result: Result<MarkdownBlock, MarkdownBlockFailure>,
}

impl BlockCompletion {
    pub(crate) fn success(
        task: &BlockRenderTask,
        document_revision: u64,
        render_generation: u64,
    ) -> Self {
        Self {
            block: task.block.id(),
            document_revision,
            render_generation,
            result: Ok(task.block.clone()),
        }
    }

    pub(crate) fn failure(
        task: &BlockRenderTask,
        document_revision: u64,
        render_generation: u64,
        failure: MarkdownBlockFailure,
    ) -> Self {
        Self {
            block: task.block.id(),
            document_revision,
            render_generation,
            result: Err(failure),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlockFailure {
    Image,
    Formula,
    Invalid,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum MarkdownBlockOutcome {
    Rendered(Arc<MarkdownBlock>),
    Fallback {
        source: Arc<str>,
        failure: MarkdownBlockFailure,
    },
}

#[derive(Default)]
pub(crate) struct ProgressiveMarkdownRenderer {
    started: bool,
    document_revision: Option<u64>,
    render_generation: u64,
    pending: VecDeque<BlockRenderTask>,
    inflight: HashMap<BlockId, BlockRenderTask>,
    outcomes: HashMap<BlockId, MarkdownBlockOutcome>,
}

impl ProgressiveMarkdownRenderer {
    pub(crate) fn schedule(
        &mut self,
        document_revision: u64,
        source: &Rope,
        document: &MarkdownDocument,
        visible: Range<usize>,
        overscan: usize,
    ) {
        let same_revision = self.document_revision == Some(document_revision);
        if self.started && !same_revision {
            self.advance_generation();
        }
        self.started = true;
        self.document_revision = Some(document_revision);
        // 同一 revision 的重新调度取消上一批等待回执：把它们归还待渲染，
        // 否则被取消的 future 不会回投，对应块会永久停在空白占位。
        let mut released = if same_revision {
            std::mem::take(&mut self.inflight)
                .into_values()
                .collect::<Vec<_>>()
        } else {
            self.inflight.clear();
            Vec::new()
        };
        released.sort_by_key(|task| task.block.id().index());
        self.pending.clear();
        if !same_revision {
            self.outcomes.clear();
        }
        self.pending.extend(released);
        let mut queued = self
            .pending
            .iter()
            .map(|task| task.block.id())
            .collect::<BTreeSet<_>>();
        if visible.is_empty() {
            return;
        }
        let count = document.blocks().len();
        let start = visible.start.saturating_sub(overscan).min(count);
        let end = visible.end.saturating_add(overscan).min(count);
        for block in &document.blocks()[start..end] {
            let id = block.id();
            if self.outcomes.contains_key(&id)
                || self.inflight.contains_key(&id)
                || !queued.insert(id)
            {
                continue;
            }
            let source = source
                .try_slice(block.source_range().clone())
                .map(|slice| slice.to_string())
                .unwrap_or_default();
            self.pending.push_back(BlockRenderTask {
                document_revision,
                render_generation: self.render_generation,
                block: block.clone(),
                source,
            });
        }
    }

    pub(crate) fn next_chunk(&mut self, limit: usize) -> Vec<BlockRenderTask> {
        let mut tasks = Vec::with_capacity(limit.min(self.pending.len()));
        while tasks.len() < limit {
            let Some(task) = self.pending.pop_front() else {
                break;
            };
            self.inflight.insert(task.block.id(), task.clone());
            tasks.push(task);
        }
        tasks
    }

    pub(crate) fn complete(&mut self, completion: BlockCompletion) {
        if self.document_revision != Some(completion.document_revision)
            || self.render_generation != completion.render_generation
        {
            return;
        }
        let Some(task) = self.inflight.remove(&completion.block) else {
            return;
        };
        let outcome = match completion.result {
            Ok(block) => MarkdownBlockOutcome::Rendered(Arc::new(block)),
            Err(failure) => MarkdownBlockOutcome::Fallback {
                source: Arc::from(task.source),
                failure,
            },
        };
        self.outcomes.insert(completion.block, outcome);
    }

    pub(crate) fn cancel(&mut self) {
        self.advance_generation();
        self.started = true;
        self.document_revision = None;
        self.pending.clear();
        self.inflight.clear();
        self.outcomes.clear();
    }

    pub(crate) fn outcome(&self, block: BlockId) -> Option<&MarkdownBlockOutcome> {
        self.outcomes.get(&block)
    }

    /// 渲染闭包只读快照：只复制请求的可见/overscan 区间，块正文以 Arc 共享不深拷贝。
    pub(crate) fn outcomes_snapshot(
        &self,
        visible: Range<usize>,
    ) -> HashMap<BlockId, MarkdownBlockOutcome> {
        self.outcomes
            .iter()
            .filter(|(id, _)| visible.contains(&id.index()))
            .map(|(id, outcome)| (*id, outcome.clone()))
            .collect()
    }

    fn advance_generation(&mut self) {
        self.render_generation = self
            .render_generation
            .checked_add(1)
            .expect("Markdown 渲染代次不得耗尽");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use slterm_document::MarkdownDocument;

    #[test]
    fn markdown_large_document_degradation() {
        assert_eq!(
            MarkdownRenderGate::evaluate(1_000, 10, MarkdownMode::Render, false),
            MarkdownRenderDecision::Progressive
        );
        assert_eq!(
            MarkdownRenderGate::evaluate(5_000_000, 100_000, MarkdownMode::Render, false),
            MarkdownRenderDecision::Progressive
        );
        for (bytes, lines) in [(5_000_001, 1), (1_000, 100_001)] {
            assert_eq!(
                MarkdownRenderGate::evaluate(bytes, lines, MarkdownMode::Render, false),
                MarkdownRenderDecision::Source
            );
            assert_eq!(
                MarkdownRenderGate::evaluate(bytes, lines, MarkdownMode::Render, true),
                MarkdownRenderDecision::Progressive
            );
        }
        assert_eq!(
            MarkdownRenderGate::evaluate(50_000_001, 1, MarkdownMode::Render, true),
            MarkdownRenderDecision::Forbidden
        );
        assert_eq!(
            MarkdownRenderGate::evaluate(1_000, 1, MarkdownMode::Source, false),
            MarkdownRenderDecision::Source
        );
    }

    #[test]
    fn progressive_renderer_scopes_viewport_and_rejects_stale_results() {
        let source = (0..8)
            .map(|index| format!("paragraph {index}\n\n"))
            .collect::<String>();
        let document = MarkdownDocument::parse(&source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        renderer.schedule(7, &Rope::from_str(&source), &document, 2..4, 1);
        let tasks = renderer.next_chunk(2);
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.block().id())
                .collect::<Vec<_>>(),
            document.blocks()[1..3]
                .iter()
                .map(|block| block.id())
                .collect::<Vec<_>>()
        );
        for task in &tasks {
            assert_eq!(task.document_revision(), 7);
            assert_eq!(task.render_generation(), 0);
        }
        let generation = tasks[0].render_generation();
        renderer.complete(BlockCompletion::success(&tasks[0], 6, generation));
        assert!(renderer.outcome(tasks[0].block().id()).is_none());
        renderer.complete(BlockCompletion::success(&tasks[0], 7, generation + 1));
        assert!(renderer.outcome(tasks[0].block().id()).is_none());

        renderer.cancel();
        renderer.complete(BlockCompletion::success(&tasks[0], 7, generation));
        assert!(renderer.outcome(tasks[0].block().id()).is_none());
        renderer.schedule(7, &Rope::from_str(&source), &document, 2..3, 0);
        let current = renderer.next_chunk(1);
        assert_eq!(current[0].render_generation(), 2);
        renderer.complete(BlockCompletion::success(&current[0], 7, 2));
        assert!(renderer.outcome(current[0].block().id()).is_some());
    }

    /// 同一 revision 的滚动不得丢弃已渲染结果或重排仍在视口的块。
    #[test]
    fn same_revision_scroll_keeps_rendered_outcomes() {
        let source = (0..8)
            .map(|index| format!("paragraph {index}\n\n"))
            .collect::<String>();
        let document = MarkdownDocument::parse(&source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        renderer.schedule(7, &Rope::from_str(&source), &document, 0..2, 0);
        let tasks = renderer.next_chunk(2);
        let generation = tasks[0].render_generation();
        let rendered_id = tasks[0].block().id();
        renderer.complete(BlockCompletion::success(&tasks[0], 7, generation));
        assert!(renderer.outcome(rendered_id).is_some());

        renderer.schedule(7, &Rope::from_str(&source), &document, 1..3, 0);
        assert!(
            renderer.outcome(rendered_id).is_some(),
            "同一 revision 的已渲染块必须保留"
        );
        assert!(
            renderer
                .next_chunk(10)
                .iter()
                .all(|task| task.block().id() != rendered_id),
            "已渲染块不得重新排入后台"
        );
    }

    /// 同一 revision 内取消上一批后，in-flight 块必须回到待渲染，不能永久空白。
    #[test]
    fn canceled_inflight_batch_is_released_for_retry() {
        let source = "first\n\nsecond\n";
        let document = MarkdownDocument::parse(source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        renderer.schedule(1, &Rope::from_str(source), &document, 0..2, 0);
        let tasks = renderer.next_chunk(2);
        assert_eq!(tasks.len(), 2);
        let generation = tasks[0].render_generation();
        let ids = tasks
            .iter()
            .map(|task| task.block().id())
            .collect::<Vec<_>>();

        renderer.schedule(1, &Rope::from_str(source), &document, 0..2, 0);
        let retry = renderer.next_chunk(10);
        assert_eq!(
            retry
                .iter()
                .map(|task| task.block().id())
                .collect::<Vec<_>>(),
            ids,
            "被取消批次的块必须重新排队"
        );
        for task in &retry {
            renderer.complete(BlockCompletion::success(task, 1, generation));
            assert!(
                renderer.outcome(task.block().id()).is_some(),
                "重新排队后必须能结算"
            );
        }
    }

    #[test]
    fn invalid_viewport_range_schedules_no_work() {
        let source = "first\n\nsecond\n";
        let document = MarkdownDocument::parse(source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        let start = 2;
        let end = 1;
        renderer.schedule(1, &Rope::from_str(source), &document, start..end, 0);
        assert!(renderer.next_chunk(2).is_empty());
    }

    #[test]
    fn single_block_failure_falls_back_to_source_without_blocking_neighbors() {
        let source = "first\n\nsecond\n";
        let document = MarkdownDocument::parse(source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        renderer.schedule(3, &Rope::from_str(source), &document, 0..2, 0);
        let tasks = renderer.next_chunk(2);
        renderer.complete(BlockCompletion::failure(
            &tasks[0],
            3,
            0,
            MarkdownBlockFailure::Formula,
        ));
        renderer.complete(BlockCompletion::success(&tasks[1], 3, 0));
        let failed = renderer.outcome(tasks[0].block().id()).unwrap();
        let MarkdownBlockOutcome::Fallback { source, failure } = failed else {
            panic!("失败块必须回退源码")
        };
        assert_eq!(source.as_ref(), "first");
        assert_eq!(failure, &MarkdownBlockFailure::Formula);
        assert!(matches!(
            renderer.outcome(tasks[1].block().id()).unwrap(),
            MarkdownBlockOutcome::Rendered(_)
        ));
    }

    /// 渲染快照只复制请求区间结果，块正文以 Arc 共享，不随已访问块数增长。
    #[test]
    fn outcomes_snapshot_is_bounded_and_shares_rendered_blocks() {
        let source = (0..40)
            .map(|index| format!("paragraph {index}\n\n"))
            .collect::<String>();
        let document = MarkdownDocument::parse(&source);
        let mut renderer = ProgressiveMarkdownRenderer::default();
        renderer.schedule(11, &Rope::from_str(&source), &document, 0..4, 0);
        let first = renderer.next_chunk(4);
        let generation = first[0].render_generation();
        for task in &first {
            renderer.complete(BlockCompletion::success(task, 11, generation));
        }
        renderer.schedule(11, &Rope::from_str(&source), &document, 10..14, 0);
        let second = renderer.next_chunk(4);
        for task in &second {
            renderer.complete(BlockCompletion::success(task, 11, generation));
        }

        let snapshot = renderer.outcomes_snapshot(1..3);
        assert_eq!(snapshot.len(), 2, "快照只能包含请求区间内的块");
        assert!(!snapshot.contains_key(&document.blocks()[0].id()));
        assert!(!snapshot.contains_key(&document.blocks()[10].id()));
        for (id, outcome) in &snapshot {
            let Some(MarkdownBlockOutcome::Rendered(shared)) = renderer.outcome(*id) else {
                panic!("已完成块必须是 Rendered");
            };
            let MarkdownBlockOutcome::Rendered(copied) = outcome else {
                panic!("快照块必须保留 Rendered 变体");
            };
            assert!(
                Arc::ptr_eq(shared, copied),
                "快照必须共享块 Arc，不得深拷贝正文"
            );
        }
        assert!(renderer.outcomes_snapshot(100..120).is_empty());
    }
}
