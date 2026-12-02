//! 进程树探针：关闭终端前判断 shell 是否仍有存活子进程。
//!
//! 关闭链只需要「是否存在后代进程」这一布尔事实；完整进程树不离开本模块，
//! 避免业务层依赖窗口外的进程枚举实现。

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};

/// 判断 `root_pid` 是否仍有存活后代进程。
///
/// 快照失败按「无后代」返回：进程枚举是关闭确认的增强信号，不能因一次
/// 内核调用失败把每次关闭都变成确认面。
pub fn has_live_descendant_processes(root_pid: u32) -> bool {
    if root_pid == 0 {
        return false;
    }
    snapshot_process_parents()
        .map(|processes| has_descendant(&processes, root_pid))
        .unwrap_or(false)
}

/// 一次 Toolhelp 快照读取全部进程的 (pid, parent pid)。
fn snapshot_process_parents() -> Option<Vec<(u32, u32)>> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return None;
    }
    let mut entry: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
    entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
    let mut processes = Vec::new();
    let mut found = unsafe { Process32FirstW(snapshot, &mut entry) };
    while found != 0 {
        processes.push((entry.th32ProcessID, entry.th32ParentProcessID));
        found = unsafe { Process32NextW(snapshot, &mut entry) };
    }
    unsafe { CloseHandle(snapshot) };
    Some(processes)
}

/// 纯逻辑：沿 parent 链判断是否存在后代；自指与环只算一次。
fn has_descendant(processes: &[(u32, u32)], root: u32) -> bool {
    let mut descendants = std::collections::BTreeSet::from([root]);
    let mut frontier = vec![root];
    while let Some(parent) = frontier.pop() {
        for &(pid, parent_pid) in processes {
            if parent_pid == parent && pid != parent && descendants.insert(pid) {
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn descendant_search_follows_the_parent_chain() {
        let processes = [(10, 1), (11, 10), (12, 11), (20, 1)];
        assert!(has_descendant(&processes, 10), "直接子进程必须命中");
        assert!(has_descendant(&processes, 1), "孙进程必须命中");
    }

    #[test]
    fn self_parented_and_unrelated_processes_are_not_descendants() {
        let processes = [(10, 10), (20, 30), (30, 20)];
        assert!(!has_descendant(&processes, 10), "自指进程不构成后代");
        assert!(!has_descendant(&processes, 99), "无关根没有后代");
        assert!(
            has_descendant(&processes, 20),
            "成环只按 parent 关系判定且必须终止"
        );
    }

    #[test]
    fn snapshot_detects_a_real_child_process() {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 5"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("测试子进程必须可启动");
        assert!(
            has_live_descendant_processes(std::process::id()),
            "当前进程刚启动的子进程必须被快照识别"
        );
        let _ = child.kill();
        let _ = child.wait();
    }
}
