//! 关闭决定面与进行中关闭意图对自动保存及正文编辑的统一闸门。

use slterm_document::DocumentId;

use super::AppRoot;

impl AppRoot {
    /// 决定面或进行中的关闭意图持有该 Document 时阻断自动保存。
    pub(super) fn document_autosave_blocked(&self, document_id: DocumentId) -> bool {
        if self.close_decision_blocks_document(document_id) {
            return true;
        }
        let contains = |intent: &slterm_workspace::CloseIntent<slterm_workspace::CloseTarget>| {
            intent
                .objects()
                .any(|object| object.id == slterm_workspace::CloseTarget::Document(document_id))
        };
        self.application_close
            .as_ref()
            .and_then(|close| close.coordinator.intent())
            .is_some_and(contains)
            || self
                .project_closes
                .values()
                .any(|close| close.coordinator.intent().is_some_and(contains))
            || self
                .terminal_close_batches
                .values()
                .any(|close| close.coordinator.intent().is_some_and(contains))
    }

    /// 关闭意图进入提交及之后阶段后冻结正文改动；Save 与等待原回执阶段保留代次复核重收集。
    pub(super) fn document_edit_frozen_by_close(&self, document_id: DocumentId) -> bool {
        let contains = |intent: &slterm_workspace::CloseIntent<slterm_workspace::CloseTarget>| {
            intent
                .objects()
                .any(|object| object.id == slterm_workspace::CloseTarget::Document(document_id))
        };
        let frozen = |phase: slterm_workspace::ClosePhase| {
            matches!(
                phase,
                slterm_workspace::ClosePhase::Running(
                    slterm_workspace::CloseStage::CommitState
                        | slterm_workspace::CloseStage::StopPty
                        | slterm_workspace::CloseStage::Cleanup
                        | slterm_workspace::CloseStage::StopServices
                        | slterm_workspace::CloseStage::CommitCleanShutdown
                )
            )
        };
        self.application_close.as_ref().is_some_and(|close| {
            frozen(close.coordinator.phase()) && close.coordinator.intent().is_some_and(contains)
        }) || self.project_closes.values().any(|close| {
            frozen(close.coordinator.phase()) && close.coordinator.intent().is_some_and(contains)
        }) || self.terminal_close_batches.iter().any(|(batch_id, close)| {
            !self.pending_batch_commits.contains(batch_id)
                && frozen(close.coordinator.phase())
                && close.coordinator.intent().is_some_and(contains)
        })
    }
}
