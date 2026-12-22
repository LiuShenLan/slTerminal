//! 关闭决定面与进行中关闭操作对自动保存及正文编辑的统一闸门。

use slterm_document::DocumentId;

use super::AppRoot;
use super::application_close::ApplicationCloseStage;
use super::close_failure::CloseOperationPhase;

fn documents_contain(entries: &[slterm_workspace::DocumentCloseEntry], id: DocumentId) -> bool {
    entries.iter().any(|entry| entry.document_id == id)
}

impl AppRoot {
    /// 决定面或未完成关闭操作持有该 Document 时阻断自动保存。
    pub(super) fn document_autosave_blocked(&self, document_id: DocumentId) -> bool {
        if self.close_decision_blocks_document(document_id) {
            return true;
        }
        let contains = |entries: &[slterm_workspace::DocumentCloseEntry]| {
            documents_contain(entries, document_id)
        };
        self.application_close.as_ref().is_some_and(|close| {
            close.stage != ApplicationCloseStage::Completed && contains(&close.document_close)
        }) || self
            .project_closes
            .values()
            .any(|close| contains(&close.document_close))
            || self
                .terminal_close_batches
                .values()
                .any(|close| contains(&close.document_close))
    }

    /// 关闭操作进入提交及之后阶段后冻结正文改动。
    pub(super) fn document_edit_frozen_by_close(&self, document_id: DocumentId) -> bool {
        let contains = |entries: &[slterm_workspace::DocumentCloseEntry]| {
            documents_contain(entries, document_id)
        };
        self.application_close.as_ref().is_some_and(|close| {
            matches!(
                close.stage,
                ApplicationCloseStage::Committing
                    | ApplicationCloseStage::StoppingPty
                    | ApplicationCloseStage::StopServices
            ) && contains(&close.document_close)
        }) || self.project_closes.values().any(|close| {
            matches!(close.phase, CloseOperationPhase::Committing)
                && contains(&close.document_close)
        }) || self.terminal_close_batches.values().any(|close| {
            matches!(close.phase, CloseOperationPhase::Committing)
                && contains(&close.document_close)
        })
    }
}
