//! 主窗口最小尺寸：随界面缩放与显示器工作区实时更新。
//!
//! GPUI 只在开窗时接收最小尺寸；运行期缩放变化没有平台接口。这里用
//! `WM_GETMINMAXINFO` 子类把逻辑下限换算为物理跟踪尺寸，并按窗口所在
//! 显示器工作区夹取，保证拖动与贴靠都不能把内容缩到不可用。

use std::mem::size_of;
use std::sync::atomic::{AtomicU32, Ordering};

use gpui::{Pixels, Size, px};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
};
use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, IsZoomed, MINMAXINFO, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    WM_GETMINMAXINFO,
};

/// 子类身份；单窗口单实例下固定值。
const MIN_SIZE_SUBCLASS_ID: usize = 0x4D_4E;

/// 逻辑下限的位模式；`0` 表示尚未登记，子类过程不覆盖 GPUI 的静态下限。
static MIN_WIDTH_BITS: AtomicU32 = AtomicU32::new(0);
static MIN_HEIGHT_BITS: AtomicU32 = AtomicU32::new(0);

/// 逻辑下限 → 物理跟踪尺寸；边框外扩后按工作区夹取。
pub(crate) fn min_track_size(
    logical: Size<Pixels>,
    scale_factor: f32,
    border: (u32, u32),
    work_area: (i32, i32),
) -> (i32, i32) {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 {
        scale_factor
    } else {
        1.0
    };
    (
        min_track_axis(f32::from(logical.width), scale, border.0, work_area.0),
        min_track_axis(f32::from(logical.height), scale, border.1, work_area.1),
    )
}

fn min_track_axis(logical: f32, scale: f32, border: u32, work_area: i32) -> i32 {
    let work = work_area.max(1);
    if !logical.is_finite() || logical <= 0.0 {
        return if logical == f32::INFINITY { work } else { 1 };
    }
    let pixels = f64::from(logical) * f64::from(scale) + f64::from(border);
    if !pixels.is_finite() || pixels >= f64::from(work) {
        return work;
    }
    let rounded = pixels.round();
    if rounded < 1.0 { 1 } else { rounded as i32 }
}

/// 登记主窗口最小尺寸并安装消息子类；只允许在原生主窗口调用一次。
pub(crate) fn install(hwnd: isize, logical: Size<Pixels>) -> Result<(), u32> {
    update_logical_min_size(logical);
    // SAFETY: HWND 来自已创建并发布的 GPUI 主窗口；子类过程只在消息循环线程执行。
    let installed =
        unsafe { SetWindowSubclass(hwnd as HWND, Some(min_size_proc), MIN_SIZE_SUBCLASS_ID, 0) };
    if installed == 0 {
        // SAFETY: 失败后立即读取线程局部错误码；无指针参数。
        return Err(unsafe { GetLastError() });
    }
    Ok(())
}

/// 缩放变化时更新逻辑下限；已安装的子类在下一次尺寸查询立即使用新值。
pub(crate) fn update_logical_min_size(logical: Size<Pixels>) {
    let sanitize = |value: Pixels| {
        let value = f32::from(value);
        if value.is_finite() && value > 0.0 {
            value
        } else {
            0.0
        }
    };
    MIN_WIDTH_BITS.store(sanitize(logical.width).to_bits(), Ordering::Relaxed);
    MIN_HEIGHT_BITS.store(sanitize(logical.height).to_bits(), Ordering::Relaxed);
}

/// 同步调整窗口到目标逻辑尺寸，并把窗口夹回所在显示器工作区。
///
/// 与 GPUI 的异步 `Window::resize` 不同，这里在返回前完成平台尺寸变更，
/// 缩放与窗口几何同帧落定，避免可见中间帧。
pub(crate) fn resize_within_work_area(hwnd: isize, logical: Size<Pixels>) -> Result<(), u32> {
    let hwnd = hwnd as HWND;
    // SAFETY: 句柄来自仍存活的 GPUI 窗口；消息循环线程内调用。
    unsafe {
        if IsZoomed(hwnd) != 0 {
            return Ok(());
        }
        let scale = window_scale_factor(hwnd);
        let border = border_offsets(hwnd);
        let work = monitor_work_area(hwnd)?;
        let (width, height) = min_track_size(logical, scale, border, (work.2, work.3));
        let mut rect: RECT = std::mem::zeroed();
        if GetWindowRect(hwnd, &mut rect) == 0 {
            return Err(GetLastError());
        }
        let x = clamp_origin(rect.left, width, work.0, work.2);
        let y = clamp_origin(rect.top, height, work.1, work.3);
        if SetWindowPos(
            hwnd,
            std::ptr::null_mut(),
            x,
            y,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        ) == 0
        {
            return Err(GetLastError());
        }
    }
    Ok(())
}

fn logical_min() -> Option<Size<Pixels>> {
    let width = f32::from_bits(MIN_WIDTH_BITS.load(Ordering::Relaxed));
    let height = f32::from_bits(MIN_HEIGHT_BITS.load(Ordering::Relaxed));
    (width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0)
        .then(|| gpui::size(px(width), px(height)))
}

fn clamp_origin(origin: i32, size: i32, work_origin: i32, work_size: i32) -> i32 {
    let max = (work_origin + work_size - size).max(work_origin);
    origin.clamp(work_origin, max)
}

fn window_scale_factor(hwnd: HWND) -> f32 {
    // SAFETY: 句柄来自仍存活的窗口；失败时按 100% DPI 兜底。
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 { 1.0 } else { dpi as f32 / 96.0 }
}

fn border_offsets(hwnd: HWND) -> (u32, u32) {
    let mut window_rect: RECT = unsafe { std::mem::zeroed() };
    let mut client_rect: RECT = unsafe { std::mem::zeroed() };
    // SAFETY: 输出结构由本函数持有；失败时按无边框处理。
    unsafe {
        if GetWindowRect(hwnd, &mut window_rect) == 0 || GetClientRect(hwnd, &mut client_rect) == 0
        {
            return (0, 0);
        }
    }
    let width = (window_rect.right - window_rect.left) - (client_rect.right - client_rect.left);
    let height = (window_rect.bottom - window_rect.top) - (client_rect.bottom - client_rect.top);
    (width.max(0) as u32, height.max(0) as u32)
}

fn monitor_work_area(hwnd: HWND) -> Result<(i32, i32, i32, i32), u32> {
    // SAFETY: 句柄来自仍存活的窗口；MONITORINFO 由本函数初始化并读取。
    unsafe {
        let monitor = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        if monitor.is_null() {
            return Err(GetLastError());
        }
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return Err(GetLastError());
        }
        Ok((
            info.rcWork.left,
            info.rcWork.top,
            info.rcWork.right - info.rcWork.left,
            info.rcWork.bottom - info.rcWork.top,
        ))
    }
}

unsafe extern "system" fn min_size_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _subclass_id: usize,
    _ref_data: usize,
) -> LRESULT {
    // 先让 GPUI 处理消息，再用运行期下限覆盖其开窗时登记的静态值。
    // SAFETY: 参数来自系统消息分发；未处理消息交回原窗口过程。
    let result = unsafe { DefSubclassProc(hwnd, message, wparam, lparam) };
    if message == WM_GETMINMAXINFO
        && let Some(logical) = logical_min()
    {
        let scale = window_scale_factor(hwnd);
        let border = border_offsets(hwnd);
        let work = monitor_work_area(hwnd).unwrap_or((0, 0, i32::MAX, i32::MAX));
        let (width, height) = min_track_size(logical, scale, border, (work.2, work.3));
        // SAFETY: WM_GETMINMAXINFO 的 lparam 指向系统提供的 MINMAXINFO。
        let info = unsafe { &mut *(lparam as *mut MINMAXINFO) };
        info.ptMinTrackSize.x = width;
        info.ptMinTrackSize.y = height;
    }
    result
}

#[cfg(test)]
mod window_min_size_tests {
    use super::*;

    /// 物理下限 = 逻辑下限 × DPI + 边框，并夹到当前显示器工作区。
    #[test]
    fn min_track_size_scales_and_clamps_to_the_work_area() {
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(760.0), gpui::px(540.0)),
                1.0,
                (16, 39),
                (1920, 1040),
            ),
            (776, 579)
        );
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(760.0), gpui::px(540.0)),
                2.0,
                (16, 39),
                (1920, 1040),
            ),
            (1536, 1040),
            "超过工作区的轴必须夹到工作区"
        );
    }

    /// 窗口原点在工作区内夹取，越界时向里推。
    #[test]
    fn origin_is_clamped_into_the_work_area() {
        assert_eq!(clamp_origin(100, 800, 0, 1920), 100);
        assert_eq!(clamp_origin(1500, 800, 0, 1920), 1120);
        assert_eq!(clamp_origin(-50, 800, 0, 1920), 0);
    }

    #[test]
    fn non_finite_and_oversized_dimensions_never_overflow_track_size() {
        let work = (1920, 1040);
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(f32::INFINITY), gpui::px(540.0)),
                1.0,
                (16, 39),
                work,
            ),
            (1920, 579),
            "无穷宽度必须钳到工作区而不是回绕退化为 1"
        );
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(f32::MAX), gpui::px(f32::NAN)),
                1.0,
                (u32::MAX, u32::MAX),
                work,
            ),
            (1920, 1),
            "极大边框与非有限输入不得溢出"
        );
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(-10.0), gpui::px(0.0)),
                1.0,
                (0, 0),
                work,
            ),
            (1, 1)
        );
        assert_eq!(
            min_track_size(
                gpui::size(gpui::px(10.0), gpui::px(10.0)),
                f32::INFINITY,
                (0, 0),
                work,
            ),
            (10, 10)
        );
    }

    #[test]
    fn invalid_logical_minimum_is_not_registered() {
        update_logical_min_size(gpui::size(gpui::px(f32::INFINITY), gpui::px(540.0)));
        assert!(logical_min().is_none());
        update_logical_min_size(gpui::size(gpui::px(f32::NAN), gpui::px(540.0)));
        assert!(logical_min().is_none());
        update_logical_min_size(gpui::size(gpui::px(-1.0), gpui::px(540.0)));
        assert!(logical_min().is_none());
        update_logical_min_size(gpui::size(gpui::px(760.0), gpui::px(540.0)));
        assert!(logical_min().is_some());
    }
}
