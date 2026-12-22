//! 原生文件／目录对话框共享的 STA 与错误映射。
//!
//! 对话框是 STA COM 模态窗口：调用线程初始化 STA，退出时只释放本线程
//! 的初始化；错误只记录 HRESULT，不插值路径或用户输入。

use std::io;

use windows::Win32::Foundation::{ERROR_CANCELLED, RPC_E_CHANGED_MODE};
use windows::Win32::System::Com::{
    COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::UI::Shell::{IShellItem, SIGDN_FILESYSPATH};
use windows::core::{HRESULT, PWSTR};

/// 后台线程 STA：对话框要求单线程单元；退出时只释放本线程的初始化。
pub(super) struct ComApartment(bool);

impl ComApartment {
    pub(super) fn initialize() -> io::Result<Self> {
        // SAFETY: CoInitializeEx 无前置条件；成对调用由 Drop 保证。
        let result = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        if result.is_ok() {
            Ok(Self(true))
        } else if result == RPC_E_CHANGED_MODE {
            Err(io::Error::other("对话框需要 STA 线程"))
        } else {
            Err(com_error(result, "初始化对话框单元"))
        }
    }
}

impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.0 {
            // SAFETY: 仅释放本次 initialize 成功的单元。
            unsafe {
                CoUninitialize();
            }
        }
    }
}

/// COM 任务内存字符串守卫：无论转换成功与否，Drop 都释放系统分配的缓冲。
pub(super) struct CoTaskString(PWSTR);

impl CoTaskString {
    pub(super) fn new(value: PWSTR) -> Self {
        Self(value)
    }

    pub(super) fn to_string(&self) -> Result<String, std::string::FromUtf16Error> {
        if self.0.0.is_null() {
            return String::from_utf16(&[0xD800]);
        }
        // SAFETY: 指针来自 COM 分配且以 NUL 结尾，生命周期由本守卫持有。
        unsafe { self.0.to_string() }
    }
}

impl Drop for CoTaskString {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            // SAFETY: 指针来自 COM 任务分配器且仅由本守卫释放一次。
            unsafe { CoTaskMemFree(Some(self.0.0 as *const _)) };
        }
    }
}

pub(super) fn is_cancelled(code: HRESULT) -> bool {
    // HRESULT_FROM_WIN32(ERROR_CANCELLED) = 0x8007_04C7。
    code == HRESULT((0x8007_0000u32 | ERROR_CANCELLED.0) as i32)
}

/// 对话框错误只保留操作类别与 HRESULT，不插值路径。
pub(super) fn com_error(code: HRESULT, operation: &str) -> io::Error {
    io::Error::other(format!("{operation}失败: hresult={:#010x}", code.0))
}

/// 解析已确认的对话框结果项为文件系统路径。
///
/// # Safety
/// 调用方必须已初始化 COM 单元并确认对话框已成功返回结果项。
pub(super) unsafe fn dialog_selection_path(
    item: &IShellItem,
    operation: &str,
) -> io::Result<std::path::PathBuf> {
    // SAFETY: item 来自成功的对话框结果，调用线程已初始化 STA。
    let name = unsafe { item.GetDisplayName(SIGDN_FILESYSPATH) }
        .map_err(|error| com_error(error.code(), operation))?;
    let text = CoTaskString::new(name)
        .to_string()
        .map_err(|_| io::Error::other("对话框路径不是有效 Unicode"))?;
    Ok(std::path::PathBuf::from(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancel_is_not_an_error() {
        assert!(is_cancelled(HRESULT(0x8007_04C7u32 as i32)));
        assert!(!is_cancelled(HRESULT(0)));
        assert!(!is_cancelled(HRESULT(0x8000_4005u32 as i32)));
    }

    #[test]
    fn com_errors_do_not_echo_paths_or_user_input() {
        let error = com_error(HRESULT(0x8000_4005u32 as i32), "打开目录对话框");
        assert!(error.to_string().starts_with("打开目录对话框失败"));
        assert!(!error.to_string().contains("D:/"));
    }

    #[test]
    fn task_string_guard_releases_invalid_unicode_results() {
        use windows::Win32::System::Com::CoTaskMemAlloc;

        // SAFETY: 分配器返回的内存足以放下 3 个 UTF-16 码元；写入后交给守卫释放。
        let raw = unsafe { CoTaskMemAlloc(6) } as *mut u16;
        assert!(!raw.is_null());
        unsafe {
            raw.write(0xD800);
            raw.add(1).write(0x007D);
            raw.add(2).write(0);
        }
        let guard = CoTaskString::new(PWSTR(raw));
        assert!(guard.to_string().is_err());
        drop(guard);
        // SAFETY: 同样验证有效路径在守卫 Drop 前可正常读取，并由守卫释放。
        let raw = unsafe { CoTaskMemAlloc(4) } as *mut u16;
        assert!(!raw.is_null());
        unsafe {
            raw.write(u16::from(b'x'));
            raw.add(1).write(0);
        }
        let guard = CoTaskString::new(PWSTR(raw));
        assert_eq!(guard.to_string().unwrap(), "x");
    }
}
