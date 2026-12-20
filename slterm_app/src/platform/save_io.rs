//! 保存/文件操作 I/O 错误的封闭分类（Windows 错误码到产品语义）。

use std::io;

/// 保存 I/O 失败的封闭分类；只影响呈现文案，不改变失败语义。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveIoFailure {
    PermissionDenied,
    Locked,
    DiskFull,
    PathMissing,
    Other,
}

pub(crate) fn classify_save_io(error: &io::Error) -> SaveIoFailure {
    use windows_sys::Win32::Foundation::{
        ERROR_ACCESS_DENIED, ERROR_DISK_FULL, ERROR_FILE_NOT_FOUND, ERROR_LOCK_VIOLATION,
        ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION,
    };

    if error.kind() == io::ErrorKind::PermissionDenied {
        return SaveIoFailure::PermissionDenied;
    }
    if error.kind() == io::ErrorKind::NotFound {
        return SaveIoFailure::PathMissing;
    }
    match error.raw_os_error() {
        Some(code) if code == ERROR_ACCESS_DENIED as i32 => SaveIoFailure::PermissionDenied,
        Some(code) if code == ERROR_SHARING_VIOLATION as i32 => SaveIoFailure::Locked,
        Some(code) if code == ERROR_LOCK_VIOLATION as i32 => SaveIoFailure::Locked,
        Some(code) if code == ERROR_DISK_FULL as i32 => SaveIoFailure::DiskFull,
        Some(code)
            if code == ERROR_FILE_NOT_FOUND as i32 || code == ERROR_PATH_NOT_FOUND as i32 =>
        {
            SaveIoFailure::PathMissing
        }
        _ => SaveIoFailure::Other,
    }
}
