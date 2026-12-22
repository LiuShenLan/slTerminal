//! 关闭收集阶段对对象内容处置的唯一决定词汇。

/// 收集阶段对单个对象确定的内容处置。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloseDecision {
    Save,
    Discard,
    NotRequired,
}
