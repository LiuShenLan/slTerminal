//! 另存为目标的原生文件对话框；只在后台执行体调用。
//!
//! 文件对话框是 STA COM 模态窗口：本模块在调用线程初始化 STA，把主窗
//! HWND 作为 owner，取消不视为错误。业务侧只经 WindowsIntegration 端口
//! 消费，真实桌面交互按测试豁免人工核验。

use std::io;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::Win32::UI::Shell::{
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FileSaveDialog, IFileSaveDialog,
};

use super::dialog_com::{ComApartment, com_error, configure_dialog, show_dialog_selection};

/// 用户选定的另存为目标；`None` = 取消。
pub(crate) fn pick_save_target(
    owner: Option<isize>,
    suggested: &Path,
) -> io::Result<Option<PathBuf>> {
    let _apartment = ComApartment::initialize()?;
    // SAFETY: 调用线程已初始化 STA；owner 是仍存活的主窗句柄或空值。
    // 对话框只在当前调用期间持有句柄，不复制或延长窗口生命周期。
    unsafe {
        let dialog: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)
            .map_err(|error| com_error(error.code(), "保存对话框"))?;
        configure_dialog(
            &dialog,
            FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT,
            suggested.parent(),
            suggested.file_name(),
            "保存对话框",
        )?;
        show_dialog_selection(&dialog, owner, "保存对话框")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_picker_returns_configured_target_without_a_dialog() {
        use crate::platform::windows_integration::{
            FakeWindowsIntegration, WindowsIntegration as _,
        };
        let windows = FakeWindowsIntegration::default();
        windows.set_save_target(Some(PathBuf::from("D:/work/copy.txt")));
        assert_eq!(
            windows
                .pick_save_target(None, Path::new("D:/work/source.txt"))
                .unwrap(),
            Some(PathBuf::from("D:/work/copy.txt"))
        );
        windows.set_save_target(None);
        assert_eq!(
            windows
                .pick_save_target(None, Path::new("D:/work/source.txt"))
                .unwrap(),
            None
        );
    }
}
