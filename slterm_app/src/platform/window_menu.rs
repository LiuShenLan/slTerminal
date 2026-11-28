//! 自绘标题栏的原生系统菜单：右键标题栏时在光标处弹出窗口菜单。

/// 在光标位置弹出主窗系统菜单；取消或菜单不可用时不产生副作用。
#[cfg(windows)]
#[cfg_attr(all(test, feature = "gpui-test-support"), allow(dead_code))]
pub(crate) fn show_at_cursor(hwnd: isize) {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetSystemMenu, PostMessageW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
        TrackPopupMenu, WM_SYSCOMMAND,
    };

    let hwnd = hwnd as windows_sys::Win32::Foundation::HWND;
    // SAFETY: 句柄来自已发布的 GPUI 主窗；菜单命令交回同一窗口消息循环。
    unsafe {
        let menu = GetSystemMenu(hwnd, 0);
        if menu.is_null() {
            return;
        }
        let mut point = POINT { x: 0, y: 0 };
        if GetCursorPos(&mut point) == 0 {
            return;
        }
        let command = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
            point.x,
            point.y,
            0,
            hwnd,
            std::ptr::null(),
        );
        if command != 0 {
            PostMessageW(hwnd, WM_SYSCOMMAND, command as usize, 0);
        }
    }
}

/// 非 Windows 构建没有系统菜单；保留统一调用面。
#[cfg(not(windows))]
pub(crate) fn show_at_cursor(_hwnd: isize) {}
