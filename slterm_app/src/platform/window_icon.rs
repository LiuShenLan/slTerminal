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

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, ICON_BIG, ICON_SMALL, SendMessageW, WM_GETICON,
        WS_OVERLAPPED,
    };

    fn wide(text: &str) -> Vec<u16> {
        text.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 真实原生窗口必须收到 WM_SETICON；只验证句柄非空，不依赖桌面合成器。
    #[test]
    fn apply_sets_big_and_small_icons_on_a_native_window() {
        let class = wide("STATIC");
        let title = wide("slterm-icon-probe");
        // SAFETY: 类名与标题在调用期间有效；窗口在处理完消息后销毁。
        let hwnd = unsafe {
            CreateWindowExW(
                0,
                class.as_ptr(),
                title.as_ptr(),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                GetModuleHandleW(std::ptr::null()),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "原生探针窗口创建失败");

        let result = super::apply(Some(hwnd as isize));
        let big = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_BIG as usize, 0) };
        let small = unsafe { SendMessageW(hwnd, WM_GETICON, ICON_SMALL as usize, 0) };
        unsafe {
            DestroyWindow(hwnd);
        }

        result.expect("测试 exe 必须嵌入资源组 ID 1");
        assert_ne!(big, 0, "大图标必须写入窗口");
        assert_ne!(small, 0, "小图标必须写入窗口");
    }
}
