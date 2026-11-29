//! 主窗口与诊断窗口的统一图标设置：只从 exe 资源组 ID 1 加载。

#[cfg(windows)]
pub(crate) fn apply(hwnd: Option<isize>) -> std::io::Result<()> {
    use std::ptr;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED, LoadImageW,
        SM_CXICON, SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
    };

    let Some(hwnd) = hwnd else {
        return Ok(());
    };
    // SAFETY: hwnd 来自当前进程活窗口；资源 ID 1 由 build.rs 嵌入并随 exe 生命周期存在。
    unsafe {
        let module = GetModuleHandleW(ptr::null());
        let load = |width: i32, height: i32| {
            LoadImageW(
                module,
                std::ptr::without_provenance(1),
                IMAGE_ICON,
                width,
                height,
                LR_DEFAULTCOLOR | LR_SHARED,
            )
        };
        let big = load(GetSystemMetrics(SM_CXICON), GetSystemMetrics(SM_CYICON));
        if big.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        SendMessageW(
            hwnd as *mut std::ffi::c_void,
            WM_SETICON,
            ICON_BIG as usize,
            big as isize,
        );
        let small = load(GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON));
        if small.is_null() {
            return Err(std::io::Error::last_os_error());
        }
        SendMessageW(
            hwnd as *mut std::ffi::c_void,
            WM_SETICON,
            ICON_SMALL as usize,
            small as isize,
        );
    }
    Ok(())
}

#[cfg(not(windows))]
pub(crate) fn apply(_hwnd: Option<isize>) -> std::io::Result<()> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "平台不支持窗口图标",
    ))
}
