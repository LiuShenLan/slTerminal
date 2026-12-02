//! 启动修复报告与提示确认状态。
//!
//! 报告只含聚合计数，不含路径或正文；确认状态持久化在本地数据根的独立
//! 小文件中，用于抑制同一修复报告在后续启动重复打扰。状态本身仍按各域
//! 既有写屏障决定是否回写，本模块不改写用户未编辑的数据。

use std::path::Path;

/// 报告确认状态文件名（本地数据根）。
const ACK_FILE: &str = "startup-report.json";

/// 启动修复聚合报告：只含计数，作为首帧提示与设置页诊断记录的单一来源。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct StartupRepairReport {
    pub(crate) workspace: usize,
    pub(crate) sidebar_version_reset: bool,
    pub(crate) agent_files_version_reset: bool,
    pub(crate) side_view_repaired: usize,
    pub(crate) side_view_damaged: usize,
}

impl StartupRepairReport {
    /// 是否存在需要告知用户的修复或跳过项。
    pub(crate) fn has_repairs(&self) -> bool {
        self.workspace > 0
            || self.sidebar_version_reset
            || self.agent_files_version_reset
            || self.side_view_repaired > 0
            || self.side_view_damaged > 0
    }

    /// 稳定指纹：只由计数构成，同一报告在重启后仍相等。
    pub(crate) fn fingerprint(&self) -> String {
        format!(
            "w{}:sv{}:af{}:sr{}:sd{}",
            self.workspace,
            self.sidebar_version_reset as u8,
            self.agent_files_version_reset as u8,
            self.side_view_repaired,
            self.side_view_damaged
        )
    }
}

/// 同一报告只提示一次：确认指纹相等时抑制首帧修复提示。
pub(crate) fn should_announce(ack: Option<&str>, report: &StartupRepairReport) -> bool {
    ack != Some(report.fingerprint().as_str())
}

#[derive(Default, serde::Serialize, serde::Deserialize)]
struct StoredAck {
    ack: Option<String>,
}

/// 读取上次确认的报告指纹；缺失、损坏或超限都按未确认处理。
pub(crate) fn load_ack(local_root: &Path) -> Option<String> {
    const MAX_BYTES: u64 = 4 * 1024;
    let path = local_root.join(ACK_FILE);
    let metadata = std::fs::metadata(&path).ok()?;
    if metadata.len() > MAX_BYTES {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    let stored: StoredAck = serde_json::from_slice(&bytes).ok()?;
    stored.ack.filter(|ack| !ack.is_empty())
}

/// 原子写入确认指纹；只由用户显式关闭或处理提示后的后台任务调用。
pub(crate) fn save_ack(local_root: &Path, ack: &str) -> std::io::Result<()> {
    let data = serde_json::to_vec(&StoredAck {
        ack: Some(ack.to_owned()),
    })
    .map_err(std::io::Error::other)?;
    crate::atomic_file::write(&local_root.join(ACK_FILE), &data)
}

/// 解析确认文件路径；当前只由测试核对落点。
#[cfg(test)]
pub(crate) fn ack_path(local_root: &Path) -> std::path::PathBuf {
    local_root.join(ACK_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_is_stable_and_ack_round_trips() {
        let temp = tempfile::tempdir().unwrap();
        let report = StartupRepairReport {
            workspace: 2,
            side_view_repaired: 1,
            ..StartupRepairReport::default()
        };
        assert_eq!(report.fingerprint(), report.clone().fingerprint());
        assert!(report.has_repairs());
        assert_eq!(load_ack(temp.path()), None);
        assert!(should_announce(None, &report));
        save_ack(temp.path(), &report.fingerprint()).unwrap();
        assert_eq!(load_ack(temp.path()), Some(report.fingerprint()));
        let ack = load_ack(temp.path());
        assert!(!should_announce(ack.as_deref(), &report));
        let changed = StartupRepairReport {
            workspace: 3,
            ..report.clone()
        };
        assert!(should_announce(ack.as_deref(), &changed));
        assert!(ack_path(temp.path()).exists());
    }

    #[test]
    fn corrupt_or_oversized_ack_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(ack_path(temp.path()), b"not-json").unwrap();
        assert_eq!(load_ack(temp.path()), None);
        std::fs::write(ack_path(temp.path()), vec![b'x'; 8 * 1024]).unwrap();
        assert_eq!(load_ack(temp.path()), None);
    }
}
