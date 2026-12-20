//! 进程树探针：关闭终端前判断 shell 是否仍有存活子进程。
//!
//! 关闭链只需要「是否存在后代进程」这一布尔事实；完整进程树不离开本模块，
//! 避免业务层依赖窗口外的进程枚举实现。

use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
};
use windows_sys::Win32::System::JobObjects::{
    JOBOBJECT_BASIC_PROCESS_ID_LIST, JobObjectBasicProcessIdList, OpenJobObjectW,
    QueryInformationJobObject,
};

const JOB_OBJECT_QUERY: u32 = 0x0004;

/// 判断 `root_pid` 是否仍有存活后代进程。
///
/// 先查该终端同名 Job Object 的成员列表：即使中间父进程已退出、Toolhelp
/// 快照里缺失父链，Job 仍保有全部后代成员。Job 不可用时回退到父链快照；
/// 快照失败按「无后代」返回，进程枚举是关闭确认的增强信号。
pub fn has_live_descendant_processes(root_pid: u32) -> bool {
    if root_pid == 0 {
        return false;
    }
    if job_has_other_member(root_pid) == Some(true) {
        return true;
    }
    snapshot_process_parents()
        .map(|processes| has_descendant(&processes, root_pid))
        .unwrap_or(false)
}

fn job_has_other_member(root_pid: u32) -> Option<bool> {
    let name: Vec<u16> = crate::tty::windows::spawn::job_name(root_pid)
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let job = unsafe { OpenJobObjectW(JOB_OBJECT_QUERY, 0, name.as_ptr()) };
    if job.is_null() {
        return None;
    }
    let mut buffer = vec![0usize; 2 + 1024];
    let bytes_len = (buffer.len() * std::mem::size_of::<usize>()) as u32;
    let mut returned = 0_u32;
    let ok = unsafe {
        QueryInformationJobObject(
            job,
            JobObjectBasicProcessIdList,
            buffer.as_mut_ptr().cast(),
            bytes_len,
            &mut returned,
        )
    };
    let list = buffer.as_ptr().cast::<JOBOBJECT_BASIC_PROCESS_ID_LIST>();
    let assigned = unsafe { (*list).NumberOfAssignedProcesses };
    let listed = unsafe { (*list).NumberOfProcessIdsInList };
    let result = if assigned > 1 {
        true
    } else if listed > 0 {
        let offset = std::mem::offset_of!(JOBOBJECT_BASIC_PROCESS_ID_LIST, ProcessIdList);
        let pids = unsafe {
            std::slice::from_raw_parts(
                (buffer.as_ptr() as *const u8).add(offset).cast::<usize>(),
                listed as usize,
            )
        };
        pids.iter().any(|&pid| pid as u32 != root_pid)
    } else if ok != 0 {
        false
    } else {
        unsafe { CloseHandle(job) };
        return None;
    };
    unsafe { CloseHandle(job) };
    Some(result)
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

/// 向 conhost 要光标真值：临时 `AttachConsole` 到 ConPTY 子进程的控制台，
/// 读 `GetConsoleScreenBufferInfo`，换算成视口相对行（0 基）与视口高度。
///
/// 进程同一时刻只能挂一个控制台，多 pane 并发对账用全局锁串行化；每次
/// 探针都 attach→读→detach。失败（子进程已退出、权限等）返回 None。
pub fn conpty_cursor_probe(pid: u32) -> Option<(usize, u16)> {
    use std::sync::Mutex;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
    };
    use windows_sys::Win32::System::Console::{
        AttachConsole, CONSOLE_SCREEN_BUFFER_INFO, FreeConsole, GetConsoleScreenBufferInfo,
    };

    static ATTACH_LOCK: Mutex<()> = Mutex::new(());
    let _guard = ATTACH_LOCK.lock().ok()?;

    // SAFETY: 纯 Win32 控制台句柄操作；FreeConsole 对无控制台进程是无害
    // no-op，收尾的 FreeConsole 恢复 GUI 进程的无控制台状态。
    unsafe {
        FreeConsole();
        if AttachConsole(pid) == 0 {
            return None;
        }
        let mut conout: Vec<u16> = "CONOUT$\0".encode_utf16().collect();
        let handle = CreateFileW(
            conout.as_mut_ptr(),
            GENERIC_READ | GENERIC_WRITE,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        );
        if handle == INVALID_HANDLE_VALUE {
            FreeConsole();
            return None;
        }
        let mut info: CONSOLE_SCREEN_BUFFER_INFO = std::mem::zeroed();
        let ok = GetConsoleScreenBufferInfo(handle, &mut info);
        CloseHandle(handle);
        FreeConsole();
        if ok == 0 {
            return None;
        }
        let row = i32::from(info.dwCursorPosition.Y) - i32::from(info.srWindow.Top);
        let rows = i32::from(info.srWindow.Bottom) - i32::from(info.srWindow.Top) + 1;
        Some((usize::try_from(row).ok()?, u16::try_from(rows.max(0)).ok()?))
    }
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
    fn job_membership_detects_descendants_without_parent_chain() {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::JobObjects::{AssignProcessToJobObject, CreateJobObjectW};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
        };
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let fake_root = 0xDEAD_BEEF_u32;
        let name: Vec<u16> = crate::tty::windows::spawn::job_name(fake_root)
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let job = unsafe { CreateJobObjectW(std::ptr::null(), name.as_ptr()) };
        assert!(!job.is_null(), "测试 Job 必须创建成功");

        let mut child = std::process::Command::new("powershell.exe")
            .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 5"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .expect("测试子进程必须可启动");
        let process = unsafe { OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, child.id()) };
        assert!(!process.is_null());
        let assigned = unsafe { AssignProcessToJobObject(job, process) };
        unsafe { CloseHandle(process) };
        assert!(assigned != 0, "子进程必须可加入测试 Job");

        assert!(
            has_live_descendant_processes(fake_root),
            "Job 成员列表必须识别缺失父链的后代"
        );

        let _ = child.kill();
        let _ = child.wait();
        unsafe { CloseHandle(job) };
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
